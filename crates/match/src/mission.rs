//! Native campaign trigger scheduler: timer / variable / population gates to
//! reinforcement arrivals, scripted sight, mission text, countdown timer, and
//! win/lose outcomes.
//! Runtime wiring is out of scope; only
//! `Mission::{new,advance,drain_sight,status,register_owner,observe_population,
//! observe_types,bind_arrival,detach_orders,tick_teams}`,
//! `Arrival`, `SightEffect`, `MissionCue`, and `MissionStatus` are public.
//! `configure_world` / `observe_world` / `observe_focus` / `bind_flashes` /
//! `flash_until` are `pub(crate)` for the match battle loop.

mod actions;
mod airlift;
pub use airlift::AirInsertion;
mod conditions;
mod construction;
mod countries;
mod delays;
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
pub(crate) use recruit::HouseObs;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem;

use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

/// Pre-parsed INI sections: name → ordered `(key, value)` pairs.
pub type Sections = BTreeMap<String, Vec<(String, String)>>;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(crate) enum Edge {
    #[default]
    North,
    East,
    South,
    West,
}

impl Edge {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "east" => Some(Self::East),
            "south" => Some(Self::South),
            "west" => Some(Self::West),
            "north" => Some(Self::North),
            _ => None,
        }
    }

    // Map edge order follows the clockwise movement circle.
    fn heading(self) -> u8 {
        match self {
            Self::North => 0,
            Self::East => 64,
            Self::South => 128,
            Self::West => 192,
        }
    }
}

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
    /// Scripted team instance from `Teams::start_arrival`; `0` means no script.
    pub group: u32,
    /// An airborne task force stays together on one transport until release.
    pub airlift: Option<Box<AirInsertion>>,
}

/// Queued shroud change from trigger actions 16 / 17 / 18 / 51 / 101.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SightEffect {
    RevealAll,
    Reset,
    Waypoint { x: i32, y: i32, radius: i32 },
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
    /// Living unit / building counts and whether the house ever appeared on-map.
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
    /// AI base plans from map house nodes; action 3 enables a non-player house plan.
    pub(crate) plans: Vec<BasePlan>,
    /// Ordered campaign houses, including those without base nodes or a factory.
    pub(crate) houses: crate::battle::houses::Houses,
    /// In-flight TaskForce fills (same-house factory); deducted from production needs.
    pub(crate) recruit_jobs: Vec<UnitProdJob>,
    /// Scratch `(type_idx, count)` while folding [`Self::recruit_jobs`] into recruit.run.
    recruit_under_scratch: Vec<(u32, u16)>,
    /// Soft recruit budget by `plans` index (capacity reused; no per-tick String map).
    pub(crate) recruit_budget_scratch: Vec<u32>,
    /// Reserved row buffer (capacity reused). Enqueue copies one Copy row by index
    /// via [`Self::recruit_production_row`] — never whole-table `extend_from_slice`.
    pub(crate) recruit_row_scratch: Vec<(u32, u32, u16)>,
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
    units: u32,
    buildings: u32,
    ever_seen: bool,
}

#[derive(Clone)]
struct TeamDef {
    house: String,
    task_force: String,
    waypoint: Option<u32>,
    transport_waypoint: Option<u32>,
    drop_pod: bool,
    use_transport_origin: bool,
    veteran_percent: u32,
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
    /// Raw `[Triggers]` house field (fields[0]) before population resolution.
    owner_name: String,
    /// Population slot for `[Triggers]` house (field 0); used by events 32 / 57 / 19..=22 / 34.
    owner_house: Option<usize>,
    /// Tick at which the relative timer (event 13) started or last re-armed.
    timer_origin: u32,
    /// Edge latch so timer / always events do not re-fire every tick until reset.
    fired_edge: bool,
    /// Blocks ForceTrigger / candidate re-entry from running the same id twice in one tick.
    last_executed_tick: Option<u32>,
    execution_count: u32,
    /// INI difficulty allow bits: `DIFF_EASY` / `DIFF_NORMAL` / `DIFF_HARD` (fields 4/5/6).
    difficulty_bits: u8,
}

/// Discrete transaction events: resolve before state predicates such as BuildingNotExists.
fn is_discrete_event(kind: u32) -> bool {
    matches!(
        kind,
        1 | 2 | 6 | 7 | 19 | 20 | 21 | 22 | 25 | 26 | 29 | 31 | 34 | 38
            ..=44 | 48 | 49 | 50 | 53 | 54 | 59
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
                // Fields 4/5/6 = easy/normal/hard. All-off rows are omitted.
                // Wrong-difficulty rows stay in `by_id` so Tags can walk attached chains.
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
                if difficulty_bits == 0 {
                    continue;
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
                    owner_name: owner_raw.to_string(),
                    owner_house,
                    timer_origin: 0,
                    fired_edge: false,
                    last_executed_tick: None,
                    execution_count: 0,
                    difficulty_bits,
                });
            }
        }

        // Stable order once: discrete pulses before state polls; preserve INI order in each group.
        let mut run_order = Vec::with_capacity(triggers.len());
        for (i, t) in triggers.iter().enumerate() {
            if t.event_driven {
                run_order.push(i);
            }
        }
        for (i, t) in triggers.iter().enumerate() {
            if !t.event_driven {
                run_order.push(i);
            }
        }

        let world = world::WorldEvents::new(sections, &by_id);

        let mut recruits = recruit::Recruiter::new(sections);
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
        let scripted = scripts::Teams::new(sections);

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
            player_credits: 0,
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
            plans: construction::read_plans(&index),
            houses: Default::default(),
            recruit_jobs: Vec::new(),
            recruit_under_scratch: Vec::new(),
            recruit_budget_scratch: Vec::new(),
            recruit_row_scratch: Vec::new(),
            recruit_busy_scratch: Vec::new(),
            team_outcome_scratch: Vec::new(),
            initial_bases: Vec::new(),
            bases_captured: !needs_base_backup,
            grid: grid::Grid::default(),
            losses: losses::Losses::default(),
            delays: delays::Delays::default(),
            input_locked: false,
            chrono_screen: None,
            radar_offline_until: None,
            flashes: flashes::Flashes::new(),
            difficulty_mask,
            conds: conditions::State::default(),
            acts,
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
        mission.recruits = recruit::Recruiter::with_rules(sections, rule_sections);
        mission
            .recruits
            .set_ai_difficulty(recruit::AiDifficulty::from_mask_label(difficulty));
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
                } else if k.eq_ignore_ascii_case("TechLevel") {
                    if let Ok(t) = v.trim().parse::<i32>() {
                        tech_level = t;
                    }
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

    /// Push `acts` / Allies= seeds onto the recruiter after a rebuild.
    fn resync_recruits_control(&mut self) {
        self.recruits.resync_from_acts(
            &self.acts.ai_triggers,
            &self.acts.ai_ratio,
            &self.acts.preferred_target,
            &self.acts.preferred_cell,
            &self.acts.production,
            &self.acts.autocreate,
            &self.acts.alliances,
            &self.player_keys,
            &self.ally_keys,
        );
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

    /// Refresh House AI economy / power observation for one house (battle loop).
    pub(crate) fn observe_ai_house(&mut self, house: &str, obs: HouseObs) {
        self.recruits.observe_ai_house(house, obs);
    }

    /// Record AITrigger weight outcome when a TeamType finishes or fails.
    pub(crate) fn record_team_outcome(&mut self, team_id: &str, succeeded: bool) {
        self.recruits.record_team_outcome(team_id, succeeded);
    }

    /// Missing TaskForce type slots for production-latched houses after the last recruit pass.
    /// `(type_idx, count)` — resolve names with [`Self::recruit_type_name`].
    pub(crate) fn recruit_production_needs(&self) -> &[(u32, u16)] {
        self.recruits.production_needs()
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

    /// Interned type name for an index from [`Self::recruit_production_needs`].
    pub(crate) fn recruit_type_name(&self, type_idx: u32) -> Option<&str> {
        self.recruits.type_name(type_idx)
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

    /// Aggregate in-flight recruit factory jobs as `(type_idx, count)` for need deduct.
    fn fold_recruit_under_construction(&mut self) {
        self.recruit_under_scratch.clear();
        for job in &self.recruit_jobs {
            match self
                .recruit_under_scratch
                .iter_mut()
                .find(|(t, _)| *t == job.type_idx)
            {
                Some((_, n)) => *n = n.saturating_add(1),
                None => self.recruit_under_scratch.push((job.type_idx, 1)),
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
            let e = power.entry(slot).or_insert(0);
            *e = e.saturating_add(add);
        }
        // Cache side gates once (at most 3 sides) instead of per-house Support queries.
        let mut side_gates: [(bool, bool); 3] = [(false, false); 3];
        if let Some(support) = support {
            for side in 0u8..3 {
                let iron = support.team_super_gate(side, true);
                let chrono = support.team_super_gate(side, false);
                side_gates[side as usize] =
                    (iron.nearly || iron.ready, chrono.nearly || chrono.ready);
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
            if support.is_some() {
                let side = self.side_of(&name) as usize;
                let (iron, chrono) = if side < 3 {
                    side_gates[side]
                } else {
                    (false, false)
                };
                obs.iron_nearly = iron;
                obs.chrono_nearly = chrono;
            } else {
                // No live Support → never pretend supers are nearly ready.
                obs.iron_nearly = false;
                obs.chrono_nearly = false;
            }
            self.recruits.observe_ai_house(&name, obs);
        }
    }

    /// Mark TRUCKA/TRUCKB and AbilityProfile facilities from live type ids.
    fn auto_mark_script_assets(&mut self, battle: &rera21_sim::battle::Battle) {
        let mut trucks: Vec<u32> = Vec::new();
        let mut facility: Vec<(u32, FacilityBits)> = Vec::new();
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            let Some(tid) = self.recruits.type_name_of(unit.id) else {
                continue;
            };
            if tid.eq_ignore_ascii_case("TRUCKA") || tid.eq_ignore_ascii_case("TRUCKB") {
                trucks.push(unit.id);
            }
            if unit.kind == KIND_BASE {
                if let Some(bits) = self.type_facility.get(tid).copied() {
                    facility.push((unit.id, bits));
                }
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
        if !trucks.is_empty() {
            trucks.sort_unstable();
            trucks.dedup();
            self.scripted.mark_truck_eligible(&trucks);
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

    pub(crate) fn seed_discovery(&mut self, visible: impl Fn(i32, i32) -> bool) {
        let player = self.basic_player_idx;
        let owners = &self.owner_by_unit;
        self.world.discover_objects(true, |id, x, y| {
            player.is_some_and(|p| owners.get(&id) == Some(&p)) || visible(x, y)
        });
    }

    pub(crate) fn observe_focus(
        &mut self,
        selected: &[u32],
        visible: impl Fn(i32, i32) -> bool,
        explored: impl Fn(i32, i32) -> bool,
    ) {
        self.world.discover_objects(false, |_, x, y| visible(x, y));
        self.world.observe_selection_and_cells(selected, explored);
    }

    /// A scripted reveal can raise object discovery inside the current
    /// logic step. Do not run the mission clock or unrelated triggers again.
    pub(crate) fn discover_revealed(
        &mut self,
        tick: u32,
        visible: impl Fn(i32, i32) -> bool,
        arrivals: &mut Vec<Arrival>,
    ) -> bool {
        if !self.world.discover_objects(false, |_, x, y| visible(x, y)) {
            return false;
        }
        let mut fired = false;
        for slot in 0..self.run_order.len() {
            let idx = self.run_order[slot];
            let trigger = &self.triggers[idx];
            if trigger.last_executed_tick != Some(tick)
                && trigger.events.iter().any(|event| event.kind == 4)
                && self.conditions_met(idx, tick)
                && self.world.consume(idx, &trigger.events)
            {
                self.fire_trigger(idx, tick, arrivals);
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
        // Facility / truck marks from rules caches + live type ids (no fog gate).
        self.auto_mark_script_assets(battle);
        // One house_order refresh for credits / combat / AI (no reentry inside run).
        self.recruits.refresh_house_order(&self.house_pop_index);
        // Power surplus + live super nearly/ready before House AI picks.
        self.refresh_house_ai_combat(battle, support.as_deref());
        self.refresh_house_ai_credits();
        self.fold_recruit_under_construction();
        self.scripted.rebuild_active_counts();
        self.recruits.run_after_house_order(
            battle,
            &mut self.scripted,
            &self.owner_by_unit,
            &self.house_pop_index,
            &self.recruit_under_scratch,
        );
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
        for i in 0..team_outcome_scratch.len() {
            let (ref team, ok) = team_outcome_scratch[i];
            recruits.record_team_outcome(team, ok);
        }
        team_outcome_scratch.clear();
    }

    /// Mark TRUCKA/TRUCKB unit ids for script TruckLoad / TruckUnload (44/45).
    pub(crate) fn mark_script_trucks(&mut self, ids: &[u32]) {
        self.scripted.mark_truck_eligible(ids);
    }

    /// Register AbilityProfile facility marks for script enters 60–63.
    pub(crate) fn mark_script_facility(
        &mut self,
        id: u32,
        grinding: bool,
        bunker: bool,
        infantry_absorb: bool,
        unit_absorb: bool,
        battle_bunker: bool,
    ) {
        self.scripted.mark_facility(
            id,
            scripts::orders_facility_mark(
                grinding,
                bunker,
                infantry_absorb,
                unit_absorb,
                battle_bunker,
            ),
        );
    }

    /// Whether campaign truck `id` currently uses the loaded imagery flag.
    pub(crate) fn truck_is_loaded(&self, id: u32) -> bool {
        self.scripted.truck_is_loaded(id)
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

    /// A surviving crew inherits the controller at the instant of destruction.
    pub(crate) fn register_crew_owner(&mut self, id: u32, slot: u32) {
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
        self.player_credits = credits;
        for pop in &mut self.house_pops {
            pop.units = 0;
            pop.buildings = 0;
        }
        for unit in units {
            if unit.hp <= 0 {
                continue;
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
            pop.ever_seen = true;
            if unit.kind == KIND_BASE {
                pop.buildings = pop.buildings.saturating_add(1);
            } else {
                pop.units = pop.units.saturating_add(1);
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
            let key = normalize(tid);
            if let Some(obs) = self.tech_types.get_mut(&key) {
                obs.count = obs.count.saturating_add(1);
            }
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
        if self.last_tick.is_some_and(|last| tick < last) {
            return Vec::new();
        }
        // Tactical composition precedes trigger execution. Multiple passes
        // within one step must share the same view, even without a renderer.
        if self.last_tick != Some(tick) {
            self.draw_revision = self.text_revision;
        }
        self.last_tick = Some(tick);
        self.expire_timed_effects(tick);

        // EnterObject-only triggers fire immediately after observe (capture path:
        // Enter → actions → OwnerChanged) before the ordinary candidate walk.
        let mut arrivals = self.deliver_immediate_entries(tick);

        // Evaluate each slot once, against the state left by previous actions.
        // Enabling a later slot can satisfy a zero delay immediately. An earlier
        // slot has already had its turn and waits for the next pass.
        for slot in 0..self.run_order.len() {
            let idx = self.run_order[slot];
            if !self.conditions_met(idx, tick) {
                continue;
            }
            // OnceAll world progress advances only after every other gate holds.
            if !self.world.consume(idx, &self.triggers[idx].events) {
                continue;
            }
            self.fire_trigger(idx, tick, &mut arrivals);
        }

        // Every trigger has had its look at the expired countdown.
        if self.countdown.expired(tick) {
            self.countdown.stop(tick);
        }
        self.world.clear();
        self.clear_condition_pulses();
        arrivals
    }

    fn fire_trigger(&mut self, idx: usize, tick: u32, arrivals: &mut Vec<Arrival>) {
        if idx >= self.triggers.len() {
            return;
        }
        {
            let t = &self.triggers[idx];
            if t.finished
                || t.disabled
                || t.destroyed
                || (t.difficulty_bits & self.difficulty_mask) == 0
                || t.last_executed_tick == Some(tick)
            {
                return;
            }
        }

        self.triggers[idx].execution_count = self.triggers[idx].execution_count.saturating_add(1);
        self.triggers[idx].fired_edge = true;
        self.triggers[idx].last_executed_tick = Some(tick);
        // Attached-trigger chains may inherit the parent's tag repeat mode.
        let repeat = self.world.repeat(idx).unwrap_or(self.triggers[idx].repeat);
        self.run_trigger_actions(idx, tick, arrivals);

        match repeat {
            RepeatMode::Repeat => {
                // Re-arm relative timers and world pulse events. Level checks /
                // AnyEvent / scenario-time stay latched so they cannot spam.
                self.triggers[idx].timer_origin = tick;
                let rearm = self.triggers[idx].events.iter().any(|event| {
                    matches!(
                        event.kind,
                        13 | 51 | 1 | 2 | 6 | 7 | 19 | 25 | 26 | 29 | 31 | 38
                            ..=44 | 48 | 49 | 50 | 53 | 54 | 59
                    )
                });
                self.triggers[idx].fired_edge = !rearm;
            }
            RepeatMode::OnceAny | RepeatMode::OnceAll => {
                self.triggers[idx].finished = true;
            }
        }
    }

    /// Execute nested force actions depth first. The same-tick latch bounds
    /// this walk by the authored triggers, including self and mutual cycles.
    fn run_trigger_actions(&mut self, root: usize, tick: u32, arrivals: &mut Vec<Arrival>) {
        let mut parents = Vec::new();
        let mut idx = root;
        let mut actions = mem::take(&mut self.triggers[idx].actions);
        let mut next = 0;
        loop {
            let Some(action) = actions.get(next) else {
                self.triggers[idx].actions = actions;
                let Some(parent) = parents.pop() else {
                    break;
                };
                (idx, actions, next) = parent;
                continue;
            };
            next += 1;
            if action.kind != 22 {
                self.run_action(idx, action, tick, arrivals);
                continue;
            }
            // ForceTrigger bypasses normal conditions and the disabled flag,
            // but still respects permanent deletion and scenario difficulty.
            let Some(child) = self.find_trigger(&action.params[1]) else {
                continue;
            };
            if !self.difficulty_allows(child) {
                continue;
            }
            let t = &mut self.triggers[child];
            if t.destroyed || t.last_executed_tick == Some(tick) {
                continue;
            }
            t.last_executed_tick = Some(tick);
            t.execution_count = t.execution_count.saturating_add(1);
            parents.push((idx, actions, next));
            idx = child;
            actions = mem::take(&mut t.actions);
            next = 0;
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
                group,
                airlift: None,
            });
        }
        arrivals.len() > before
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
    /// `units` yields `(id, kind, typeId)`; action 131 only binds `kind == 2`.
    pub(crate) fn bind_flashes<'a>(
        &mut self,
        tick: u32,
        units: impl Iterator<Item = (u32, u8, &'a str)>,
    ) {
        let scripted = &self.scripted;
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
        veteran_percent: entry(entries, "VeteranLevel")
            .and_then(parse_i64)
            .unwrap_or(1)
            .clamp(1, 3)
            .saturating_sub(1) as u32
            * 100,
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
            plan.enabled = true;
            plan.side = side;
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
        enabled: side != 0,
        nodes: Vec::new(),
        job: None,
        retry: 0,
        credits: 0,
    });
}

fn parse_bool_flag(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    matches!(t.as_bytes()[0].to_ascii_uppercase(), b'1' | b'T' | b'Y')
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
mod tests {
    use super::*;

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

    fn action_line(kind: u32, team: &str, waypoint: &str) -> String {
        // count, type, p1..p7
        format!("1,{kind},0,{team},0,0,0,0,{waypoint}")
    }

    #[test]
    fn campaign_control_is_per_house_even_for_allies_sharing_a_country() {
        use rera21_sim::battle::{Battle, KIND_INFANTRY, SIDE_ALLY, SIDE_ENEMY};
        let mut mission = Mission::new(&sections(&[
            ("Basic", &[("Player", "Local")]),
            (
                "Houses",
                &[
                    ("0", "Local"),
                    ("1", "West"),
                    ("2", "East"),
                    ("3", "North"),
                    ("4", "South"),
                ],
            ),
            (
                "Local",
                &[("PlayerControl", "no"), ("Allies", "West,East,North")],
            ),
            ("West", &[("Country", "Shared"), ("PlayerControl", "yes")]),
            ("East", &[("Country", "Shared")]),
            (
                "North",
                &[("Country", "Reserve"), ("playercontrol", "TRUE")],
            ),
            ("South", &[("PlayerControl", "yes"), ("Allies", "South")]),
        ]));
        let mut units = Vec::new();
        for (id, name) in [
            (1, "Local"),
            (2, "West"),
            (3, "East"),
            (4, "Reserve"),
            (5, "South"),
        ] {
            let side = mission.side_of(name);
            mission.register_owner(id, name);
            units.push(Unit {
                id,
                side,
                kind: KIND_INFANTRY,
                x: id as i32,
                y: 1,
                hp: 100,
            });
        }
        let mut b = Battle::new(6, 3, units, vec![false; 18]);
        b.set_campaign(true);
        mission.seed_battle_houses(&mut b);
        assert!(b.player_controls(1));
        assert!(b.player_controls(2));
        assert!(!b.player_controls(3));
        assert!(b.player_controls(4));
        assert!(b.player_controls(5));
        assert_ne!(b.mission_house(2), b.mission_house(3));
        assert_eq!(b.mission_house(4), mission.house_slot("North"));
        assert!(b.units()[1..4].iter().all(|u| u.side == SIDE_ALLY));
        assert_eq!(b.units()[4].side, SIDE_ENEMY);
        assert!(!mission.houses_allied("Local", "South"));
        assert!(!mission.owns(2, "Local"));
        assert!(!mission.owns(2, "East"));
    }

    #[test]
    fn same_side_script_transfer_updates_command_access_and_keeps_the_team() {
        use rera21_sim::battle::{Battle, KIND_INFANTRY, SIDE_ALLY};
        let rules = sections(&[("Countries", &[("0", "Home")])]);
        let map = sections(&[
            ("Basic", &[("Player", "Local")]),
            ("Countries", &[("0", "Partner"), ("1", "Transport")]),
            (
                "Houses",
                &[("0", "Local"), ("1", "Escort"), ("2", "Detachment")],
            ),
            (
                "Local",
                &[("Country", "Home"), ("Allies", "Escort,Detachment")],
            ),
            (
                "Escort",
                &[("Country", "Transport"), ("PlayerControl", "no")],
            ),
            (
                "Detachment",
                &[("Country", "Partner"), ("PlayerControl", "yes")],
            ),
            ("ScriptTypes", &[("0", "Transfer")]),
            ("Transfer", &[("0", "20,1"), ("1", "5,2")]),
            ("TeamTypes", &[("0", "Team")]),
            ("Team", &[("Script", "Transfer")]),
        ]);
        let mut mission = Mission::with_rules(&map, Some(&rules), "normal");
        let units = (1..=2)
            .map(|id| Unit {
                id,
                side: SIDE_ALLY,
                kind: KIND_INFANTRY,
                x: id as i32,
                y: 1,
                hp: 100,
            })
            .collect();
        let mut b = Battle::new(4, 3, units, vec![false; 12]);
        b.set_campaign(true);
        mission.register_owner(1, "Transport");
        mission.register_owner(2, "Transport");
        mission.seed_battle_houses(&mut b);
        assert!(!b.player_controls(1));
        let group = mission.scripted.start("Team", SIDE_ALLY);
        mission.bind_arrival(group, 1);
        mission.tick_teams(&mut b);
        assert!(mission.scripted.busy(1));
        assert!(mission.owns(1, "Partner"));
        assert_eq!(b.mission_house(1), mission.house_slot("Detachment"));
        assert!(b.player_controls(1));
        assert_eq!(b.mission_house(2), mission.house_slot("Escort"));
        assert!(!b.player_controls(2));
        assert!(b.units().iter().all(|u| u.side == SIDE_ALLY));
        mission.bind_battle_owner(&mut b, 1, "Escort");
        assert!(!b.player_controls(1));
        assert!(mission.owns(1, "Transport"));
    }

    #[test]
    fn transport_consent_uses_named_houses_even_on_the_same_ally_side() {
        use rera21_sim::battle::{Battle, KIND_INFANTRY, KIND_TANK, SIDE_ALLY};
        let mut mission = Mission::new(&sections(&[
            ("Basic", &[("Player", "Local")]),
            ("Local", &[("Country", "Home"), ("Allies", "East,West")]),
            ("East", &[("Country", "West"), ("Allies", "Home")]),
            ("West", &[("Country", "West"), ("Allies", "West")]),
            ("North", &[("Country", "North"), ("Allies", "Local")]),
        ]));
        let mut b = Battle::new(
            10,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 1,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: SIDE_ALLY,
                    kind: KIND_TANK,
                    x: 8,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 3,
                    side: SIDE_ALLY,
                    kind: KIND_TANK,
                    x: 7,
                    y: 1,
                    hp: 100,
                },
            ],
            vec![false; 40],
        );
        b.set_campaign(true);
        mission.register_owner(1, "home");
        mission.register_owner(2, "East");
        mission.register_owner(3, "WEST");
        mission.seed_battle_houses(&mut b);
        let eligible = |b: &Battle, host| b.boarding_candidates(host, 1, 1, [(1, 1)].into_iter());
        assert_eq!(eligible(&b, 2), vec![1]);
        assert!(eligible(&b, 3).is_empty());
        assert!(!b.boarding_refused(3, 1, 1, [(1, 2)].into_iter()));
        assert!(!b.board(&[(1, 1)], 3, 1, 1));
        assert!(b.order_idle(1));
        assert!(b.board(&[(1, 1)], 2, 1, 1));
        assert!(b.boarding_into(1, 2));
        mission.bind_battle_owner(&mut b, 2, "North");
        assert!(!b.boarding_into(1, 2));
        assert_eq!(mission.house_slot("Local"), mission.house_slot("home"));
        assert_ne!(mission.house_slot("East"), mission.house_slot("West"));
    }

    #[test]
    fn full_trigger_pass_keeps_every_action_and_reinforcement() {
        let mut secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
        ]);
        let many_events = format!("65{}", ",8,0,0".repeat(65));
        let many_actions = format!("260{}", ",7,0,tm,0,0,0,0,A".repeat(260));
        for i in 0..130 {
            let key = format!("trig{i}");
            secs.entry("Triggers".into())
                .or_default()
                .push((key.clone(), "Greece,<none>,n,0,1,1,1,0".into()));
            secs.entry("Events".into())
                .or_default()
                .push((key.clone(), many_events.clone()));
            let actions = if i == 0 {
                many_actions.clone()
            } else {
                action_line(7, "tm", "A")
            };
            secs.entry("Actions".into())
                .or_default()
                .push((key, actions));
        }
        let mut mission = Mission::new(&secs);
        assert_eq!(mission.advance(0).len(), 389);
        assert!(mission.triggers.iter().all(|t| t.execution_count == 1));
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn force_chain_unwinds_in_order_and_a_cycle_runs_once_per_tick() {
        let mut secs = Sections::new();
        for i in 0..130 {
            let key = format!("t{i}");
            let disabled = u8::from(i != 0);
            secs.entry("Triggers".into())
                .or_default()
                .push((key.clone(), format!("Greece,<none>,n,{disabled},1,1,1,0")));
            secs.entry("Events".into())
                .or_default()
                .push((key.clone(), "1,8,0,0".into()));
            let child = (i + 1) % 130;
            // A post-force action must resume at the caller, even through a cycle.
            let actions = format!("2,22,0,t{child},0,0,0,0,A,11,0,n{i},0,0,0,0,A");
            secs.entry("Actions".into())
                .or_default()
                .push((key, actions));
        }
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(1);
        assert!(
            mission
                .triggers
                .iter()
                .all(|t| t.execution_count == 1 && t.actions.len() == 2)
        );
        assert_eq!(mission.texts.last().map(String::as_str), Some("n0"));
    }

    #[test]
    fn scenario_timer_reinforces_via_action7_and_alpha_waypoint() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            (
                "Greece",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "GoodGuy")],
            ),
            (
                "GoodGuy",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            ("Waypoints", &[("0", "1005"), ("26", "20030")]), // AA → 26, (30,20)
            ("TaskForces", &[("0", "tf1")]),
            ("tf1", &[("0", "3,E1"), ("1", "1,HTK")]),
            ("TeamTypes", &[("0", "team1")]),
            (
                "team1",
                &[
                    ("House", "Soviets"),
                    ("TaskForce", "tf1"),
                    ("Waypoint", "AA"),
                ],
            ),
            ("Tags", &[("tag1", "0,Timer,trig1")]),
            ("Triggers", &[("trig1", "Soviets,<none>,Rein,0,1,1,1,0")]),
            // Events=1,47,0,1 → one second ends on tick 15.
            ("Events", &[("trig1", "1,47,0,1")]),
            ("Actions", &[("trig1", &action_line(7, "team1", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(14).is_empty());
        let got = mission.advance(15);
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            Arrival {
                type_id: "E1".into(),
                owner: "Soviets".into(),
                side: 1,
                x: 30,
                y: 20,
                count: 3,
                heading: 0,
                group: 0,
                airlift: None,
            }
        );
        assert_eq!(got[1].group, got[0].group);
        assert_eq!(got[1].type_id, "HTK");
        assert_eq!(got[1].side, 1);
        // One-shot: no repeat.
        assert!(mission.advance(32).is_empty());
    }

    #[test]
    fn relative_three_seconds_fires_on_the_deadline() {
        // Real map form Events=1,13,0,3: paramKind then seconds — not type-marker-as-value,
        // not ×6 Westwood tenths. Strict > at 15 Hz → first fire at tick 46.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,3")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(0).is_empty());
        assert!(mission.advance(44).is_empty());
        let got = mission.advance(45);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "E1");
        assert!(mission.advance(47).is_empty());
    }

    #[test]
    fn repeat_relative_timer_rearms_without_per_tick_spam() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,DOG")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "2,n,trig")]), // Repeat
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,1")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(14).is_empty());
        assert_eq!(mission.advance(15).len(), 1);
        assert!(mission.advance(15).is_empty());
        assert!(mission.advance(16).is_empty());
        assert!(mission.advance(29).is_empty());
        assert_eq!(mission.advance(30).len(), 1);
    }

    #[test]
    fn enabled_triggers_observe_their_turn_in_the_current_pass() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            (
                "Triggers",
                &[
                    ("early", "Greece,<none>,n,1,1,1,1,0"),
                    ("start", "Greece,<none>,n,0,1,1,1,0"),
                    ("relay", "Greece,<none>,n,1,1,1,1,0"),
                    ("late", "Greece,<none>,n,1,1,1,1,0"),
                    ("cancel", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("early", "1,13,0,0"),
                    ("start", "1,13,0,0"),
                    ("relay", "1,13,0,0"),
                    ("late", "1,13,0,0"),
                    ("cancel", "1,13,0,0"),
                ],
            ),
            (
                "Actions",
                &[
                    ("early", "1,47,0,0,0,0,0,0,A"),
                    ("start", "2,53,0,early,0,0,0,0,A,53,0,relay,0,0,0,0,A"),
                    ("relay", "1,53,0,late,0,0,0,0,A"),
                    ("late", "1,54,0,cancel,0,0,0,0,A"),
                    ("cancel", "1,46,0,0,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        mission.advance(0);
        let last =
            |m: &Mission, id: &str| m.triggers[m.find_trigger(id).unwrap()].last_executed_tick;
        assert_eq!(last(&mission, "early"), None);
        assert_eq!(last(&mission, "relay"), Some(0));
        assert_eq!(last(&mission, "late"), Some(0));
        assert_eq!(last(&mission, "cancel"), None);
        mission.advance(1);
        assert_eq!(last(&mission, "early"), Some(1));
        assert_eq!(last(&mission, "late"), Some(0));
        assert_eq!(last(&mission, "cancel"), None);
    }

    #[test]
    fn enable_restarts_an_active_relative_timer() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,SHAD")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t0", "0,n,late"), ("t1", "0,n,nudge")]),
            (
                "Triggers",
                &[
                    ("late", "Greece,<none>,n,0,1,1,1,0"),
                    ("nudge", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("late", "1,13,0,3"),
                    ("nudge", "1,47,0,1"), // at tick 15, enable late again
                ],
            ),
            (
                "Actions",
                &[
                    ("late", &action_line(7, "tm", "A")),
                    ("nudge", "1,53,0,late,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        // The scenario clock stays absolute. The second enable starts a fresh 3s wait.
        assert!(mission.advance(15).is_empty());
        assert!(mission.advance(45).is_empty());
        assert!(mission.advance(59).is_empty());
        assert_eq!(mission.advance(60).len(), 1);
        assert!(mission.advance(61).is_empty());
    }

    #[test]
    fn parse_events_supports_param_kind_two_extension() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E2")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            // type 47, paramKind 2 consumes two data fields; first data field is seconds.
            ("Events", &[("trig", "1,47,2,1,9")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(14).is_empty());
        assert_eq!(mission.advance(15).len(), 1);
    }

    #[test]
    fn action80_uses_explicit_waypoint_and_ally_side() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            (
                "Greece",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            (
                "GoodGuy",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            ("Houses", &[("0", "Greece"), ("1", "GoodGuy")]),
            ("Waypoints", &[("5", "7008")]), // (8,7)
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,ENGINEER")]),
            ("TeamTypes", &[("0", "allyteam")]),
            (
                "allyteam",
                &[
                    ("House", "GoodGuy"),
                    ("TaskForce", "tf"),
                    ("Waypoint", "A"), // ignored when action supplies P7
                ],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "GoodGuy,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]), // AnyEvent
            ("Actions", &[("trig", &action_line(80, "allyteam", "5"))]),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].side, 2);
        assert_eq!(got[0].x, 8);
        assert_eq!(got[0].y, 7);
        assert_eq!(got[0].owner, "GoodGuy");
    }

    #[test]
    fn arrival_heading_follows_authoring_house_and_country_alias() {
        for (edge, expected) in [("South", 128), (" east ", 64), ("WEST", 192), ("", 0)] {
            let data = sections(&[
                ("Houses", &[("0", "Alpha")]),
                ("Alpha", &[("Country", "Delta"), ("Edge", edge)]),
                ("Waypoints", &[("0", "2002")]),
                ("TaskForces", &[("0", "manifest")]),
                ("manifest", &[("0", "1,CAR")]),
                ("TeamTypes", &[("0", "team")]),
                (
                    "team",
                    &[
                        ("House", "Delta"),
                        ("TaskForce", "manifest"),
                        ("Waypoint", "A"),
                    ],
                ),
            ]);
            let mut m = Mission::new(&data);
            let mut out = Vec::new();
            assert!(m.reinforce("team", None, false, &mut out));
            assert_eq!(out[0].heading, expected);
            assert!(m.reinforce("team", None, true, &mut out));
            assert_eq!(out[1].heading, 0);
        }
    }

    #[test]
    fn action80_alpha_waypoint_overrides_team_default() {
        // P7 "AA" must beat TeamTypes Waypoint "A"; parse_waypoint_number alone drops letters.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001"), ("26", "20030")]), // A=(1,1), AA=(30,20)
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", &action_line(80, "tm", "AA"))]),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].x, got[0].y), (30, 20));
    }

    #[test]
    fn action7_keeps_team_default_when_p7_is_letter() {
        // Action 7 ignores P7 and lands on the team waypoint.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001"), ("26", "20030")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "AA"))]),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].x, got[0].y), (1, 1));
    }

    #[test]
    fn action107_lands_at_alpha_waypoint_and_pushes_cue() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001"), ("26", "20030")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", &action_line(107, "tm", "AA"))]),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].x, got[0].y), (30, 20));
        let st = mission.status();
        assert_eq!(st.cues.len(), 1);
        assert_eq!(st.cues[0].kind, 107);
        assert_eq!(st.cues[0].value, "");
        assert_eq!(st.cues[0].x, Some(30));
        assert_eq!(st.cues[0].y, Some(20));
    }

    #[test]
    fn chrono_screen_stacks_with_manual_lock_and_expires_without_47() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            // P2 duration = 2 → total lock window 2*2+45 = 49 ticks.
            ("Actions", &[("trig", "1,127,0,2,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.advance(10);
        assert!(mission.input_locked());
        let st = mission.status();
        assert!(st.input_locked);
        assert_eq!(st.chrono_white, 0); // age 0 → fade-in starts at 0
        mission.advance(11);
        assert_eq!(mission.status().chrono_white, 127); // age 1 of 2 → 255/2
        mission.advance(12);
        assert_eq!(mission.status().chrono_white, 255); // white hold
        // Manual unlock must not clear chrono lock.
        mission.input_locked = false;
        assert!(mission.input_locked());
        // Manual lock stacks: set then chrono still active.
        mission.input_locked = true;
        assert!(mission.input_locked());
        mission.input_locked = false;
        // Last active tick: start=10, total=49 → age 48 at tick 58.
        mission.advance(58);
        assert!(mission.input_locked());
        assert_eq!(mission.status().chrono_white, 127); // fade-out step=1 → 255/2
        mission.advance(59);
        assert!(!mission.input_locked());
        assert_eq!(mission.status().chrono_white, 0);
        assert!(!mission.status().input_locked);
    }

    #[test]
    fn radar_offline_only_for_local_player_and_auto_restores() {
        let local = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", "1,139,0,3,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&local);
        mission.advance(5);
        assert!(mission.status().radar_offline);
        mission.advance(7);
        assert!(mission.status().radar_offline); // until = 5+3 = 8
        mission.advance(8);
        assert!(!mission.status().radar_offline);

        let enemy = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Soviets,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", "1,139,0,3,0,0,0,0,A")]),
        ]);
        let mut enemy_mission = Mission::new(&enemy);
        enemy_mission.advance(5);
        assert!(!enemy_mission.status().radar_offline);
    }

    #[test]
    fn chrono_and_radar_ignore_non_positive_durations() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            (
                "Tags",
                &[("ta", "0,a,zero"), ("tb", "0,b,neg"), ("tc", "0,c,bad")],
            ),
            (
                "Triggers",
                &[
                    ("zero", "Greece,<none>,n,0,1,1,1,0"),
                    ("neg", "Greece,<none>,n,0,1,1,1,0"),
                    ("bad", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[("zero", "1,8,0,0"), ("neg", "1,8,0,0"), ("bad", "1,8,0,0")],
            ),
            (
                "Actions",
                &[
                    ("zero", "1,127,0,0,0,0,0,0,A"),
                    ("neg", "1,139,0,-1,0,0,0,0,A"),
                    ("bad", "1,127,0,x,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        mission.advance(0);
        assert!(!mission.input_locked());
        assert_eq!(mission.status().chrono_white, 0);
        assert!(!mission.status().radar_offline);
    }

    #[test]
    fn player_side_zero_and_transport_waypoint_fallback() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("3", "4002")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,MTNK")]),
            ("TeamTypes", &[("0", "pt")]),
            (
                "pt",
                &[
                    ("House", "Greeks"), // country alias of player
                    ("TaskForce", "tf"),
                    ("TransportWaypoint", "D"), // D = 3
                ],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "pt", "0"))]),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].side, 0);
        assert_eq!((got[0].x, got[0].y), (2, 4));
    }

    #[test]
    fn enable_disable_force_and_local_variable_gate() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "4,E2")]),
            ("TeamTypes", &[("0", "enemy")]),
            (
                "enemy",
                &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("VariableNames", &[("3", "flag,0")]),
            (
                "Tags",
                &[
                    ("ta", "0,a,armed"),
                    ("tb", "0,b,body"),
                    ("tc", "0,c,control"),
                ],
            ),
            (
                "Triggers",
                &[
                    // Initially disabled body.
                    ("body", "Soviets,<none>,body,1,1,1,1,0"),
                    // Controller: when local 3 set, enable body then force it.
                    ("control", "Greece,<none>,ctrl,0,1,1,1,0"),
                    // Arm: set local 3 after one second.
                    ("armed", "Greece,<none>,arm,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("body", "1,36,0,3"), // LocalIsSet 3
                    ("control", "1,36,0,3"),
                    ("armed", "1,47,0,1"),
                ],
            ),
            (
                "Actions",
                &[
                    ("body", &action_line(7, "enemy", "A")),
                    ("control", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
                    // Real map layout: kind,P1,P2… — LocalSet index is P2 (params[1]).
                    ("armed", "1,56,0,3,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(0).is_empty());
        // At t=16 armed sets local; control runs on the next advance.
        assert!(mission.advance(16).is_empty());
        let got = mission.advance(17);
        // control enables+forces body → reinforcement
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].count, 4);
        assert_eq!(got[0].type_id, "E2");
    }

    #[test]
    fn local_set_clear_read_p2_and_reject_illegal_indexes() {
        // Real layout 1,56,0,47,… writes locals[47]; artificial 1,56,47,0,… must not.
        let set_secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("VariableNames", &[("47", "flag,0")]),
            ("Tags", &[("ts", "0,n,set"), ("tw", "0,n,wrong")]),
            (
                "Triggers",
                &[
                    ("set", "Greece,<none>,n,0,1,1,1,0"),
                    ("wrong", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("set", "1,8,0,0"), ("wrong", "1,47,0,1")]),
            (
                "Actions",
                &[
                    ("set", "1,56,0,47,0,0,0,0,A"),
                    // ElapsedScenarioTime 1s so wrong runs after set; P1 holds 47 by mistake.
                    ("wrong", "1,56,47,0,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&set_secs);
        assert!(!mission.locals.get(&47).copied().unwrap_or(false));
        let _ = mission.advance(0);
        assert!(
            mission.locals.get(&47).copied().unwrap_or(false),
            "LocalSet must read P2"
        );
        // wrong trigger still blocked by elapsed gate.
        assert!(!mission.locals.get(&0).copied().unwrap_or(false));
        let _ = mission.advance(16);
        // Wrong layout writes params[1]=0, never 47-from-P1.
        assert!(mission.locals.get(&0).copied().unwrap_or(false));
        assert!(mission.locals.get(&47).copied().unwrap_or(false));

        let clear_secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("VariableNames", &[("47", "flag,1")]),
            ("Tags", &[("tc", "0,n,clear"), ("tg", "0,n,gate")]),
            (
                "Triggers",
                &[
                    ("clear", "Greece,<none>,n,0,1,1,1,0"),
                    ("gate", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("clear", "1,36,0,47"), ("gate", "1,37,0,47")]),
            (
                "Actions",
                &[
                    ("clear", "1,57,0,47,0,0,0,0,A"),
                    ("gate", "1,11,0,CLEARED,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut cleared = Mission::new(&clear_secs);
        assert!(cleared.locals.get(&47).copied().unwrap_or(false));
        let _ = cleared.advance(0);
        // Same tick: LocalIsSet clears 47, then LocalIsCleared posts text.
        assert!(!cleared.locals.get(&47).copied().unwrap_or(false));
        assert!(cleared.texts.iter().any(|t| t == "CLEARED"));

        let bad_secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Tags", &[("tn", "0,n,neg"), ("tg", "0,n,garbage")]),
            (
                "Triggers",
                &[
                    ("neg", "Greece,<none>,n,0,1,1,1,0"),
                    ("garbage", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("neg", "1,8,0,0"), ("garbage", "1,8,0,0")]),
            (
                "Actions",
                &[
                    ("neg", "1,56,0,-3,0,0,0,0,A"),
                    ("garbage", "1,56,0,abc,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut bad = Mission::new(&bad_secs);
        let _ = bad.advance(0);
        assert!(!bad.locals.contains_key(&0));
        assert!(bad.locals.values().all(|&v| !v));
    }

    #[test]
    fn global_set_clear_independent_of_locals_and_other_missions() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("VariableNames", &[("5", "localFlag,0")]),
            (
                "Tags",
                &[
                    ("ta", "0,n,arm"),
                    ("tb", "0,n,when_set"),
                    ("tc", "0,n,after_clear"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("arm", "Greece,<none>,n,0,1,1,1,0"),
                    ("when_set", "Greece,<none>,n,0,1,1,1,0"),
                    ("after_clear", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("arm", "1,8,0,0"),
                    ("when_set", "1,27,0,5"),
                    ("after_clear", "1,28,0,5"),
                ],
            ),
            (
                "Actions",
                &[
                    // GlobalSet P2=5 plus LocalSet P2=5 — distinct stores.
                    ("arm", "2,28,0,5,0,0,0,0,A,56,0,5,0,0,0,0,A"),
                    ("when_set", "2,11,0,GSET,0,0,0,0,A,29,0,5,0,0,0,0,A"),
                    ("after_clear", "1,11,0,GCLEAR,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(!mission.globals.get(&5).copied().unwrap_or(false));
        let _ = mission.advance(0);
        assert!(mission.texts.iter().any(|t| t == "GSET"));
        assert!(mission.texts.iter().any(|t| t == "GCLEAR"));
        assert!(!mission.globals.get(&5).copied().unwrap_or(false));
        assert!(
            mission.locals.get(&5).copied().unwrap_or(false),
            "GlobalClear must not touch locals"
        );

        let other = Mission::new(&secs);
        assert!(
            !other.globals.get(&5).copied().unwrap_or(false),
            "globals must not leak across Mission instances"
        );
        assert!(!other.locals.get(&5).copied().unwrap_or(false));
    }

    #[test]
    fn unknown_event_blocks_even_with_any_event_or_timer() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,DOG")]),
            ("TeamTypes", &[("0", "ok")]),
            (
                "ok",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t1", "0,n,mixed"), ("t2", "0,n,timed")]),
            (
                "Triggers",
                &[
                    ("mixed", "Greece,<none>,n,0,1,1,1,0"),
                    ("timed", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            // Unsupported 99 must not be ignored beside AnyEvent or ElapsedTime.
            (
                "Events",
                &[("mixed", "2,99,0,0,8,0,0"), ("timed", "2,99,0,0,13,0,1")],
            ),
            (
                "Actions",
                &[
                    ("mixed", &action_line(7, "ok", "A")),
                    ("timed", &action_line(7, "ok", "A")),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(0).is_empty());
        assert!(mission.advance(16).is_empty());
    }

    #[test]
    fn missing_taskforce_and_malformed_trigger_lines_are_skipped() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,DOG")]),
            ("TeamTypes", &[("0", "ok"), ("1", "bad")]),
            (
                "ok",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "bad",
                &[
                    ("House", "Greece"),
                    ("TaskForce", "missing"),
                    ("Waypoint", "A"),
                ],
            ),
            ("Tags", &[("t1", "0,n,good"), ("t2", "0,n,broken")]),
            (
                "Triggers",
                &[
                    ("good", "Greece,<none>,n,0,1,1,1,0"),
                    ("broken", "nope"), // malformed
                ],
            ),
            ("Events", &[("good", "1,8,0,0")]),
            (
                "Actions",
                &[("good", "2,7,0,bad,0,0,0,0,A,7,0,ok,0,0,0,0,A")],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "DOG");
    }

    #[test]
    fn relative_timer_starts_when_enabled_and_force_depth_is_bounded() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,SHAD")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t0", "0,n,late"), ("t1", "0,n,loop")]),
            (
                "Triggers",
                &[
                    ("late", "Greece,<none>,n,1,1,1,1,0"), // disabled; event 13 relative
                    ("loop", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("late", "1,13,0,1"), ("loop", "1,8,0,0")]),
            (
                "Actions",
                &[
                    ("late", &action_line(7, "tm", "A")),
                    // Mutual force terminates at the same-tick latch.
                    ("loop", "2,22,0,loop,0,0,0,0,A,53,0,late,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(0); // enables late via loop force chain; no arrival yet
        assert!(mission.advance(14).is_empty());
        let got = mission.advance(15);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "SHAD");
    }

    #[test]
    fn alphabetic_waypoint_codec_matches_catalog() {
        assert_eq!(parse_alpha_waypoint("A"), Some(0));
        assert_eq!(parse_alpha_waypoint("Z"), Some(25));
        assert_eq!(parse_alpha_waypoint("AA"), Some(26));
        assert_eq!(parse_alpha_waypoint("AB"), Some(27));
    }

    fn sight_action(kind: u32, waypoint_p2: &str) -> String {
        // Real maps store reveal/unreveal waypoint in P2 (params[1]), e.g. 1,17,0,99,0,0,0,0,A
        format!("1,{kind},0,{waypoint_p2},0,0,0,0,A")
    }

    fn sight_mission(actions: &str) -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            // Waypoint 5 → (8,7); 26/AA → (30,20)
            ("Waypoints", &[("5", "7008"), ("26", "20030")]),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", actions)]),
        ]);
        Mission::new(&secs)
    }

    #[test]
    fn reveal_map_and_reshroud_queue_global_sight_effects() {
        let mut mission = sight_mission("2,16,0,0,0,0,0,0,A,51,0,0,0,0,0,0,A");
        assert!(mission.advance(0).is_empty());
        let effects = mission.drain_sight();
        assert_eq!(effects, vec![SightEffect::RevealAll, SightEffect::Reset]);
        assert!(mission.drain_sight().is_empty());
    }

    #[test]
    fn waypoint_radius_obeys_scenario_overrides_and_zero() {
        let rules = sections(&[("General", &[("RevealTriggerRadius", "9")])]);
        for (value, radius) in [("", 9), ("4", 4), ("0", 0), ("17", 10)] {
            let map = sections(&[
                ("General", &[("revealtriggerradius", value)]),
                ("Waypoints", &[("5", "7008")]),
                ("Triggers", &[("start", "Greece,<none>,n,0,1,1,1,0")]),
                ("Events", &[("start", "1,8,0,0")]),
                ("Actions", &[("start", "1,17,0,5,0,0,0,0,A")]),
            ]);
            let mut mission = Mission::with_rules(&map, Some(&rules), "normal");
            mission.advance(0);
            let effects = mission.drain_sight();
            if radius == 0 {
                assert!(effects.is_empty());
            } else {
                assert_eq!(effects, vec![SightEffect::Waypoint { x: 8, y: 7, radius }]);
            }
        }
    }

    #[test]
    fn reveal_around_and_zone_use_waypoint_p2_and_default_radius() {
        // Only action 17 uses the elevated waypoint projection.
        let mut mission = sight_mission("2,17,0,5,0,0,0,0,A,18,0,26,0,0,0,0,A");
        assert!(mission.advance(0).is_empty());
        assert_eq!(
            mission.drain_sight(),
            vec![
                SightEffect::Waypoint {
                    x: 8,
                    y: 7,
                    radius: 5
                },
                SightEffect::Reveal {
                    x: 30,
                    y: 20,
                    radius: 5
                },
            ]
        );
    }

    #[test]
    fn unreveal_around_waypoint_queues_hide_and_skips_unknown_wp() {
        let mut mission = sight_mission("2,101,0,5,0,0,0,0,A,101,0,99,0,0,0,0,A");
        assert!(mission.advance(0).is_empty());
        assert_eq!(
            mission.drain_sight(),
            vec![SightEffect::Hide {
                x: 8,
                y: 7,
                radius: 5
            }]
        );
    }

    #[test]
    fn sight_effects_accumulate_until_drained_across_advances() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("Tags", &[("t0", "0,n,first"), ("t1", "2,n,pulse")]),
            (
                "Triggers",
                &[
                    ("first", "Greece,<none>,n,0,1,1,1,0"),
                    ("pulse", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("first", "1,8,0,0"), ("pulse", "1,13,0,1")]),
            (
                "Actions",
                &[
                    ("first", "1,16,0,0,0,0,0,0,A"),
                    ("pulse", "1,17,0,0,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(0);
        assert_eq!(mission.drain_sight(), vec![SightEffect::RevealAll]);
        assert!(mission.advance(16).is_empty());
        assert_eq!(
            mission.drain_sight(),
            vec![SightEffect::Waypoint {
                x: 1,
                y: 1,
                radius: 5
            }]
        );
    }

    #[test]
    fn alpha_waypoint_in_p2_resolves_like_numeric() {
        let mut mission = sight_mission(&sight_action(17, "AA"));
        assert!(mission.advance(0).is_empty());
        assert_eq!(
            mission.drain_sight(),
            vec![SightEffect::Waypoint {
                x: 30,
                y: 20,
                radius: 5
            }]
        );
    }

    fn end_action(kind: u32, house_id: &str) -> String {
        format!("1,{kind},0,{house_id},0,0,0,0,A")
    }

    fn two_house_mission(actions: &str) -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            (
                "Greece",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            (
                "GoodGuy",
                &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
            ),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "GoodGuy")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", actions)]),
        ]);
        Mission::new(&secs)
    }

    #[test]
    fn winner_is_player_house_sets_status_zero() {
        let mut mission = two_house_mission(&end_action(1, "0"));
        assert_eq!(mission.status().winner, None);
        let _ = mission.advance(0);
        assert_eq!(mission.status().winner, Some(0));
    }

    #[test]
    fn winner_is_enemy_house_is_player_loss() {
        let mut mission = two_house_mission(&end_action(1, "1"));
        let _ = mission.advance(0);
        assert_eq!(mission.status().winner, Some(1));
    }

    #[test]
    fn loser_is_enemy_is_player_win_until_the_enemy_wins() {
        for (actions, winner) in [
            ("1,2,0,1,0,0,0,0,A", Some(0)),
            ("2,2,0,1,0,0,0,0,A,1,0,1,0,0,0,0,A", Some(1)),
        ] {
            let mut mission = two_house_mission(actions);
            let _ = mission.advance(0);
            assert_eq!(mission.status().winner, winner);
        }
    }

    #[test]
    fn only_the_players_own_house_shares_the_named_result() {
        // GoodGuy is allied with Basic.Player, but its result is the opposite one.
        for (action, winner) in [(1, Some(1)), (2, Some(0))] {
            let mut mission = two_house_mission(&end_action(action, "2"));
            let _ = mission.advance(0);
            assert_eq!(mission.status().winner, winner);
        }
    }

    #[test]
    fn declared_results_lock_input_and_only_a_loss_replaces_a_win() {
        let end = |actions: &str| {
            let mut mission = two_house_mission(actions);
            let _ = mission.advance(0);
            assert!(mission.input_locked());
            let ending = mission.ending().unwrap();
            (ending.won, ending.due(89, 90), ending.due(90, 90))
        };
        // Naming a house leaves time to savour the result.
        assert_eq!(end("1,1,0,0,0,0,0,0,A"), (true, false, true));
        assert_eq!(end("1,2,0,0,0,0,0,0,A"), (false, false, true));
        // Declaring it outright does not.
        assert_eq!(end("1,67,0,0,0,0,0,0,A"), (true, true, true));
        assert_eq!(end("1,68,0,0,0,0,0,0,A"), (false, true, true));
        // A forced end is a win unless a result exists already.
        assert_eq!(end("1,69,0,0,0,0,0,0,A"), (true, false, true));
        assert_eq!(
            end("2,2,0,0,0,0,0,0,A,69,0,0,0,0,0,0,A"),
            (false, false, true)
        );
        assert_eq!(
            end("2,1,0,0,0,0,0,0,A,2,0,0,0,0,0,0,A"),
            (false, false, true)
        );
        assert_eq!(
            end("2,2,0,0,0,0,0,0,A,1,0,0,0,0,0,0,A"),
            (false, false, true)
        );
    }

    #[test]
    fn global_variables_pass_to_the_next_mission() {
        let mut first =
            two_house_mission("3,28,0,13,0,0,0,0,A,28,0,12,0,0,0,0,A,29,0,12,0,0,0,0,A");
        let _ = first.advance(0);
        assert_eq!(first.globals(), 1 << 13);
        let mut next = two_house_mission("1,28,0,49,0,0,0,0,A");
        next.carry_globals(first.globals());
        let _ = next.advance(0);
        assert_eq!(next.globals(), 1 << 13 | 1 << 49);
        assert_eq!(two_house_mission("0").globals(), 0);
    }

    #[test]
    fn text_trigger_keeps_last_six_keys_and_bumps_revision() {
        let keys: Vec<String> = (0..8).map(|i| format!("TXT_{i}")).collect();
        let mut parts = vec!["8".to_string()];
        for key in &keys {
            parts.push(format!("11,0,{key},0,0,0,0,A"));
        }
        let actions = parts.join(",");
        let mut mission = two_house_mission(&actions);
        assert_eq!(mission.status().revision, 0);
        let _ = mission.advance(0);
        let st = mission.status();
        assert_eq!(st.revision, 8);
        assert_eq!(st.draw_revision, 0);
        let _ = mission.advance(0);
        assert_eq!(mission.status().draw_revision, 0);
        let _ = mission.advance(1);
        assert_eq!(mission.status().draw_revision, 8);
        assert_eq!(
            st.texts,
            vec![
                "TXT_2".to_owned(),
                "TXT_3".to_owned(),
                "TXT_4".to_owned(),
                "TXT_5".to_owned(),
                "TXT_6".to_owned(),
                "TXT_7".to_owned(),
            ]
        );
    }

    #[test]
    fn mission_timer_set_stop_extend_and_event14() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[("t0", "0,n,arm"), ("t1", "0,n,pause"), ("t2", "0,n,done")],
            ),
            (
                "Triggers",
                &[
                    ("arm", "Greece,<none>,n,0,1,1,1,0"),
                    ("pause", "Greece,<none>,n,0,1,1,1,0"),
                    ("done", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("arm", "1,8,0,0"),
                    ("pause", "1,47,0,1"),
                    ("done", "1,14,0,0"),
                ],
            ),
            (
                "Actions",
                &[
                    // Set 3s (which starts it), name it, then stop immediately.
                    (
                        "arm",
                        "3,27,0,3,0,0,0,0,A,103,0,TIMER_KEY,0,0,0,0,A,24,0,0,0,0,0,0,A",
                    ),
                    // At 1s: start again and extend +1 → 4s from the frozen 3s value.
                    ("pause", "2,23,0,0,0,0,0,0,A,25,0,1,0,0,0,0,A"),
                    ("done", &action_line(7, "tm", "A")),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(0);
        let st = mission.status();
        assert_eq!(st.timer_label.as_deref(), Some("TIMER_KEY"));
        assert_eq!(st.timer_seconds, None);
        assert!(st.winner.is_none());

        // Stopped: hidden, and simulation time alone must not expire or shrink it.
        assert!(mission.advance(14).is_empty());
        assert_eq!(mission.status().timer_seconds, None);

        // pause at tick 15: start + extend → 4 seconds, then run down.
        assert!(mission.advance(15).is_empty());
        assert_eq!(mission.status().timer_seconds, Some(4));
        let expire_at = 15 + 15 * 4;
        assert!(mission.advance(expire_at - 1).is_empty());
        assert_eq!(mission.status().timer_seconds, Some(0));
        let got = mission.advance(expire_at);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "E1");
        // The step that reports the expiry also takes the countdown away.
        assert_eq!(mission.status().timer_seconds, None);
    }

    #[test]
    fn changing_a_stopped_countdown_sets_it_going_again() {
        let mut c = Countdown::default();
        assert!(!c.expired(9));
        c.run(10, 0, 5);
        assert_eq!((c.remaining(5), c.remaining(20)), (150, 135));
        c.stop(20);
        assert_eq!((c.since, c.remaining(900)), (None, 135));
        c.start(900);
        c.start(905);
        assert_eq!(c.remaining(910), 125);
        c.stop(910);
        // Extending or shortening a stopped countdown sets it going again.
        c.run(2, c.remaining(950), 950);
        assert_eq!((c.since, c.remaining(951)), (Some(950), 154));
        c.run(-60, c.remaining(951), 951);
        assert!(c.expired(951));
        c.run(i64::MAX, 0, 0);
        assert_eq!(c.remaining(0), u32::MAX);
    }

    #[test]
    fn shortening_a_stopped_timer_shows_and_runs_it_again() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Tags", &[("t0", "0,n,arm"), ("t1", "0,n,cut")]),
            (
                "Triggers",
                &[
                    ("arm", "Greece,<none>,n,0,1,1,1,0"),
                    ("cut", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("arm", "1,8,0,0"), ("cut", "1,47,0,1")]),
            (
                "Actions",
                &[
                    // Name, set 5s, stop, and show text — a stopped timer keeps its time.
                    (
                        "arm",
                        "4,103,0,OLD,0,0,0,0,A,27,0,5,0,0,0,0,A,24,0,0,0,0,0,0,A,11,0,HELLO,0,0,0,0,A",
                    ),
                    ("cut", "1,26,0,2,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(0);
        assert_eq!(mission.status().texts, vec!["HELLO".to_string()]);
        assert_eq!(mission.status().revision, 1);
        assert_eq!(mission.status().timer_seconds, None);
        // Setting a countdown drops the text of the previous one.
        assert_eq!(mission.status().timer_label, None);
        let _ = mission.advance(16);
        assert_eq!(mission.status().timer_seconds, Some(3));
        let _ = mission.advance(16 + 45);
        assert_eq!(mission.status().timer_seconds, None);
    }

    fn pop_unit(id: u32, side: u8, kind: u8, hp: i32) -> Unit {
        Unit {
            id,
            side,
            x: 0,
            y: 0,
            hp,
            kind,
        }
    }

    /// Houses.0=Player vs Countries.0=ExtraCountry — LoserIs(0) must hit the player house.
    fn houses_vs_countries_sections(events: &str, actions: &str) -> Sections {
        sections(&[
            ("Basic", &[("Player", "Player")]),
            ("Player", &[("Country", "Americans"), ("Allies", "Player")]),
            (
                "ExtraCountry",
                &[("Country", "ExtraCountry"), ("Allies", "ExtraCountry")],
            ),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Player"), ("1", "Soviets"), ("2", "ExtraCountry")],
            ),
            (
                "Countries",
                &[("0", "ExtraCountry"), ("1", "Americans"), ("2", "Russians")],
            ),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "1,n,trig")]), // OnceAll — AND all events
            ("Triggers", &[("trig", "Player,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", events)]),
            ("Actions", &[("trig", actions)]),
        ])
    }

    #[test]
    fn houses_id_outranks_countries_for_loser_is() {
        // Timer-only LoserIs(0): Countries.0 is ExtraCountry, but Houses.0 is Player.
        let secs = houses_vs_countries_sections("1,13,0,1", &end_action(2, "0"));
        let mut mission = Mission::new(&secs);
        mission.observe_population(
            &[pop_unit(
                1,
                SIDE_PLAYER,
                rera21_sim::battle::KIND_INFANTRY,
                100,
            )],
            0,
        );
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, None);
        let _ = mission.advance(16);
        // LoserIs(Player) → player loss.
        assert_eq!(mission.status().winner, Some(1));
    }

    #[test]
    fn destroyed_all_and_timer_wait_until_house_cleared() {
        // Real map form: Events=2,11,0,0,13,0,1 with LoserIs(0).
        let secs = houses_vs_countries_sections("2,11,0,0,13,0,1", &end_action(2, "0"));
        let mut mission = Mission::new(&secs);
        mission.register_owner(1, "Player");
        mission.register_owner(2, "Player");
        let living = [
            pop_unit(1, SIDE_PLAYER, rera21_sim::battle::KIND_INFANTRY, 100),
            pop_unit(2, SIDE_PLAYER, rera21_sim::battle::KIND_BASE, 800),
        ];
        mission.observe_population(&living, 0);
        assert!(mission.advance(0).is_empty());
        // Timer alone must not settle while the player still has objects.
        mission.observe_population(&living, 0);
        assert!(mission.advance(16).is_empty());
        assert_eq!(mission.status().winner, None);

        // Clear population → DestroyedAll(0) + elapsed timer → LoserIs.
        mission.observe_population(&[], 0);
        let got = mission.advance(17);
        assert!(got.is_empty());
        assert_eq!(mission.status().winner, Some(1));
    }

    #[test]
    fn destroyed_all_never_seen_house_does_not_fire() {
        let secs = houses_vs_countries_sections("1,11,0,0", &end_action(2, "0"));
        let mut mission = Mission::new(&secs);
        // No register / observe for Player — missing data must not infer wiped.
        mission.observe_population(&[], 0);
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, None);
    }

    #[test]
    fn reinforcement_only_start_does_not_instant_lose() {
        // No initial player objects; DestroyedAll(player) must stay false until seen.
        let secs = houses_vs_countries_sections("1,11,0,0", "2,2,0,0,0,0,0,0,A,7,0,tm,0,0,0,0,A");
        let mut mission = Mission::new(&secs);
        mission.observe_population(&[], 0);
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, None);
    }

    #[test]
    fn units_buildings_and_credits_conditions() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[
                    ("tu", "0,n,units"),
                    ("tb", "0,n,builds"),
                    ("tc", "0,n,creds"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("units", "Greece,<none>,n,0,1,1,1,0"),
                    ("builds", "Greece,<none>,n,0,1,1,1,0"),
                    ("creds", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("units", "1,9,0,1"),    // DestroyedAllUnits Soviets
                    ("builds", "1,10,0,1"),  // DestroyedAllBuildings Soviets
                    ("creds", "1,12,0,500"), // CreditsExceed 500
                ],
            ),
            (
                "Actions",
                &[
                    ("units", &action_line(7, "tm", "A")),
                    ("builds", "1,11,0,BASES_GONE,0,0,0,0,A"),
                    ("creds", "1,11,0,RICH,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        mission.register_owner(10, "Soviets");
        mission.register_owner(11, "Soviets");
        // Tank + base: neither destroy condition holds; credits still low.
        mission.observe_population(
            &[
                pop_unit(10, 1, rera21_sim::battle::KIND_TANK, 100),
                pop_unit(11, 1, rera21_sim::battle::KIND_BASE, 800),
            ],
            100,
        );
        assert!(mission.advance(0).is_empty());
        assert!(mission.status().texts.is_empty());

        // Clear units only → event 9 reinforce; buildings remain so event 10 waits.
        mission.observe_population(&[pop_unit(11, 1, rera21_sim::battle::KIND_BASE, 800)], 100);
        let got = mission.advance(1);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "E1");
        assert!(mission.status().texts.is_empty());

        // Clear buildings → event 10 text; credits still low.
        mission.observe_population(&[], 100);
        let _ = mission.advance(2);
        assert_eq!(mission.status().texts, vec!["BASES_GONE".to_string()]);

        // CreditsExceed strict >: 500 is not enough, 501 is.
        mission.observe_population(&[], 500);
        let _ = mission.advance(3);
        assert_eq!(mission.status().texts, vec!["BASES_GONE".to_string()]);
        mission.observe_population(&[], 501);
        let _ = mission.advance(4);
        assert_eq!(
            mission.status().texts,
            vec!["BASES_GONE".to_string(), "RICH".to_string()]
        );
    }

    #[test]
    fn side0_defaults_to_basic_player_other_sides_not_guessed() {
        let secs = houses_vs_countries_sections("1,11,0,0", &end_action(2, "0"));
        let mut mission = Mission::new(&secs);
        // Unregistered side-0 counts as Player; unregistered enemy must not.
        mission.observe_population(
            &[
                pop_unit(1, SIDE_PLAYER, rera21_sim::battle::KIND_INFANTRY, 100),
                pop_unit(9, 1, rera21_sim::battle::KIND_INFANTRY, 100),
            ],
            0,
        );
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, None);
        // Drop only the player unit — DestroyedAll(Player) fires even if orphan enemy remains.
        mission.observe_population(&[pop_unit(9, 1, rera21_sim::battle::KIND_INFANTRY, 100)], 0);
        let _ = mission.advance(1);
        assert_eq!(mission.status().winner, Some(1));
    }

    #[test]
    fn destroy_then_timed_reinforce_still_spawns() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,HTK")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "1,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            // DestroyedAllUnits(Soviets) AND 1s timer → reinforce.
            ("Events", &[("trig", "2,9,0,1,13,0,1")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.register_owner(5, "Soviets");
        mission.observe_population(&[pop_unit(5, 1, rera21_sim::battle::KIND_INFANTRY, 50)], 0);
        assert!(mission.advance(0).is_empty());
        mission.observe_population(&[pop_unit(5, 1, rera21_sim::battle::KIND_INFANTRY, 50)], 0);
        assert!(mission.advance(16).is_empty());
        mission.observe_population(&[], 0);
        let got = mission.advance(17);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "HTK");
        assert_eq!(got[0].count, 2);
        assert_eq!(got[0].owner, "Soviets");
    }

    fn tech_mission(events: &str) -> (Mission, crate::rules::Rules) {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,CARRIER")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", events)]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
            ("AircraftTypes", &[("0", "CARRIER")]),
            ("CARRIER", &[("Strength", "100"), ("Cost", "1")]),
        ]);
        let rules = crate::rules::Rules::new(&secs);
        (Mission::new(&secs), rules)
    }

    #[test]
    fn tech_type_absent_carrier_reinforces_when_none_live() {
        // Real map form: Events=1,61,2,0,CARRIER
        let (mut mission, rules) = tech_mission("1,61,2,0,CARRIER");
        mission.observe_types(Some(&rules), std::iter::empty());
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "CARRIER");
    }

    #[test]
    fn tech_type_absent_does_not_fire_while_carrier_lives() {
        let (mut mission, rules) = tech_mission("1,61,2,0,CARRIER");
        mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn tech_type_unknown_never_fires_exists_or_absent() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("ta", "0,n,abs"), ("te", "0,n,ex")]),
            (
                "Triggers",
                &[
                    ("abs", "Greece,<none>,n,0,1,1,1,0"),
                    ("ex", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[("abs", "1,61,2,0,MISSING"), ("ex", "1,60,2,1,MISSING")],
            ),
            (
                "Actions",
                &[
                    ("abs", &action_line(7, "tm", "A")),
                    ("ex", &action_line(7, "tm", "A")),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("E1", &[("Strength", "100")]),
        ]);
        let rules = crate::rules::Rules::new(&secs);
        let mut mission = Mission::new(&secs);
        mission.observe_types(Some(&rules), std::iter::empty());
        assert!(mission.advance(0).is_empty());
        mission.observe_types(Some(&rules), ["MISSING"].into_iter());
        assert!(mission.advance(1).is_empty());
    }

    #[test]
    fn tech_type_exists_counts_globally_across_sides() {
        let (mut mission, rules) = tech_mission("1,60,2,2,CARRIER");
        // One each side — global tally must reach 2.
        mission.observe_types(Some(&rules), ["CARRIER", "carrier"].into_iter());
        let got = mission.advance(0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "CARRIER");
    }

    #[test]
    fn tech_type_exists_requires_at_least_one_even_when_p2_zero() {
        let (mut mission, rules) = tech_mission("1,60,2,0,CARRIER");
        mission.observe_types(Some(&rules), std::iter::empty());
        assert!(mission.advance(0).is_empty());
        mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
        assert_eq!(mission.advance(1).len(), 1);
    }

    #[test]
    fn tech_type_param_kind_two_does_not_squeeze_following_event() {
        // type string must not steal tokens from the next event (AnyEvent → reinforce).
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "2,61,2,0,CARRIER,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
            ("AircraftTypes", &[("0", "CARRIER")]),
            ("CARRIER", &[("Strength", "100")]),
        ]);
        let rules = crate::rules::Rules::new(&secs);
        let mut mission = Mission::new(&secs);
        // CARRIER present → event 61 false → AND AnyEvent must not fire.
        mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
        assert!(mission.advance(0).is_empty());
        // Clear CARRIER → both events true → reinforce.
        mission.observe_types(Some(&rules), std::iter::empty());
        assert_eq!(mission.advance(1).len(), 1);
    }

    #[test]
    fn parse_events_rejects_oversized_count_before_allocate() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            // Claim 999 events with almost no tokens — must not allocate / fire.
            ("Events", &[("trig", "999,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn parse_actions_rejects_oversized_count_before_allocate() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            // Claim 999 actions with one action's worth of tokens.
            ("Actions", &[("trig", "999,7,0,tm,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn observe_types_without_rules_keeps_conditions_false() {
        let (mut mission, _rules) = tech_mission("1,61,2,0,CARRIER");
        mission.observe_types(None, std::iter::empty());
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn credits_below_strict_less_than_threshold() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,creds")]),
            ("Triggers", &[("creds", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("creds", "1,52,0,500")]), // CreditsBelow 500
            ("Actions", &[("creds", "1,11,0,POOR,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        // Equal must not fire; strict < only.
        mission.observe_population(&[], 500);
        assert!(mission.advance(0).is_empty());
        assert!(mission.status().texts.is_empty());
        mission.observe_population(&[], 499);
        let _ = mission.advance(1);
        assert_eq!(mission.status().texts, vec!["POOR".to_string()]);
    }

    #[test]
    fn unresolved_house_world_enter_does_not_fire() {
        // Event 1 with house id 99 missing from Houses — must stay false even with AnyEvent AND.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "2,1,0,99,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
        mission.observe_population(&[], 0);
        mission.observe_world(&battle, |_| None);
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn building_exists_unresolved_owner_house_blocks() {
        // Trigger house "Ghost" is not in house_pop_index → event 32 must not fire.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Ghost,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,32,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
        mission.observe_population(&[], 0);
        mission.observe_world(&battle, |_| None);
        assert!(mission.advance(0).is_empty());
    }

    #[test]
    fn world_pulse_and_timer_require_both_gates() {
        // EnteredBy(any house) AND 1s timer — timer alone must not reinforce.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "2,1,0,-1,13,0,1")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
        mission.observe_population(&[], 0);
        mission.observe_world(&battle, |_| None);
        assert!(mission.advance(0).is_empty());
        mission.observe_population(&[], 0);
        mission.observe_world(&battle, |_| None);
        // No enter pulse → timer expiry alone must not fire.
        assert!(mission.advance(16).is_empty());
    }

    #[test]
    fn unknown_event_still_blocks_with_world_sibling() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            // Unknown 99 AND AnyEvent — must never reinforce.
            ("Events", &[("trig", "2,99,0,0,8,0,0")]),
            ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        assert!(mission.advance(0).is_empty());
    }

    fn cue_action(kind: u32, p2: &str, p7: &str) -> String {
        format!("1,{kind},0,{p2},0,0,0,0,{p7}")
    }

    fn cue_mission(actions: &str) -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001"), ("5", "7008")]),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", actions)]),
        ]);
        Mission::new(&secs)
    }

    #[test]
    fn presentation_cues_emit_on_fire_and_keep_seq_across_frames() {
        // Tick 0: sound + speech; later relative timer fires camera at P7.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001"), ("5", "7008")]),
            ("Tags", &[("t0", "0,n,now"), ("t1", "0,n,later")]),
            (
                "Triggers",
                &[
                    ("now", "Greece,<none>,n,0,1,1,1,0"),
                    ("later", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("now", "1,8,0,0"), ("later", "1,13,0,1")]),
            (
                "Actions",
                &[
                    ("now", "2,19,0,GUN13,0,0,0,0,A,21,0,EVA_QUAI,0,0,0,0,A"),
                    ("later", &cue_action(48, "0", "5")),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        assert_eq!(mission.ending(), None);
        assert!(mission.status().cues.is_empty());
        let rev0 = mission.status().revision;
        let _ = mission.advance(0);
        let st0 = mission.status();
        assert_eq!(st0.cues.len(), 2);
        assert_eq!(st0.cues[0].seq, 1);
        assert_eq!(st0.cues[0].tick, 0);
        assert_eq!(st0.cues[0].kind, 19);
        assert_eq!(st0.cues[0].value, "GUN13");
        assert_eq!(st0.cues[0].x, None);
        assert_eq!(st0.cues[1].seq, 2);
        assert_eq!(st0.cues[1].kind, 21);
        assert_eq!(st0.cues[1].value, "EVA_QUAI");
        assert_eq!(st0.revision, rev0, "cues must not bump text_revision");
        let _ = mission.advance(14);
        assert_eq!(mission.status().cues.len(), 2);
        let _ = mission.advance(15);
        let st1 = mission.status();
        assert_eq!(st1.cues.len(), 3);
        assert_eq!(st1.cues[2].seq, 3);
        assert_eq!(st1.cues[2].tick, 15);
        assert_eq!(st1.cues[2].kind, 48);
        assert_eq!(st1.cues[2].x, Some(8));
        assert_eq!(st1.cues[2].y, Some(7));
        // Same snapshot again: seqs unchanged (no duplicate emission).
        assert_eq!(mission.status().cues[2].seq, 3);
    }

    #[test]
    fn presentation_cues_skip_invalid_waypoint_and_disabled_trigger() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            (
                "Tags",
                &[("toff", "0,n,off"), ("ton", "0,n,on"), ("tbad", "0,n,bad")],
            ),
            (
                "Triggers",
                &[
                    ("off", "Greece,<none>,n,1,1,1,1,0"),
                    ("on", "Greece,<none>,n,0,1,1,1,0"),
                    ("bad", "Greece,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[("off", "1,8,0,0"), ("on", "1,8,0,0"), ("bad", "1,8,0,0")],
            ),
            (
                "Actions",
                &[
                    ("off", &cue_action(19, "NOSOUND", "A")),
                    ("on", &cue_action(99, "AMB_BIRD", "A")),
                    // 99 / 55 / 116 require P7; unknown wp must not emit.
                    (
                        "bad",
                        "3,99,0,AMB_BIRD,0,0,0,0,99,55,0,1,0,0,0,0,ZZ,116,0,0,0,0,0,0,99",
                    ),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let _ = mission.advance(0);
        let cues = mission.status().cues;
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, 99);
        assert_eq!(cues[0].value, "AMB_BIRD");
        assert_eq!(cues[0].x, Some(1));
        assert_eq!(cues[0].y, Some(1));
    }

    #[test]
    fn move_camera_never_uses_the_speed_as_a_missing_waypoint() {
        let mut mission = cue_mission(&cue_action(48, "0", "ZZ"));
        let _ = mission.advance(0);
        assert!(mission.status().cues.is_empty());
    }

    #[test]
    fn presentation_cues_camera_falls_back_to_p2_and_restarts_seq() {
        // P7 none → fall back to P2 waypoint A → (1,1).
        let mut mission = cue_mission(&cue_action(112, "A", "<none>"));
        let _ = mission.advance(0);
        let cues = mission.status().cues;
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].seq, 1);
        assert_eq!(cues[0].kind, 112);
        assert_eq!(cues[0].x, Some(1));
        assert_eq!(cues[0].y, Some(1));

        // Fresh mission instance restarts seq at 1.
        let mut again = cue_mission(&cue_action(19, "GUN13", "A"));
        let _ = again.advance(0);
        assert_eq!(again.status().cues[0].seq, 1);
        assert_eq!(again.ending(), None);
    }

    #[test]
    fn presentation_preserves_a_full_batch_and_blank_value_skips() {
        // Every cue remains available until the client presents this batch.
        let mut parts = Vec::with_capacity(33);
        for i in 0..33 {
            parts.push(format!("19,0,S{i},0,0,0,0,A"));
        }
        let actions = format!("33,{}", parts.join(","));
        let mut mission = cue_mission(&actions);
        let rev = mission.status().revision;
        let _ = mission.advance(0);
        let cues = mission.status().cues;
        assert_eq!(cues.len(), 33);
        assert_eq!(cues[0].seq, 1);
        assert_eq!(cues[0].value, "S0");
        assert_eq!(cues[32].seq, 33);
        assert_eq!(cues[32].value, "S32");
        assert_eq!(mission.status().revision, rev);
        mission.acknowledge_cues(32);
        assert_eq!(mission.status().cues[0].seq, 33);
        mission.acknowledge_cues(33);
        assert!(mission.status().cues.is_empty());

        // Empty / <none> sound must not emit and must not touch text_revision.
        let mut blank = cue_mission("2,19,0,,0,0,0,0,A,19,0,<none>,0,0,0,0,A");
        let rev_b = blank.status().revision;
        let _ = blank.advance(0);
        assert!(blank.status().cues.is_empty());
        assert_eq!(blank.status().revision, rev_b);
    }

    #[test]
    fn discrete_destroy_disables_building_not_exists_before_fail() {
        // INI lists BuildingNotExists failure first; destroy pulse must still run first
        // and DisableTrigger it in the same tick so the mission does not lose.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Tags", &[("tf", "0,Fail,fail"), ("obj", "0,Kill,kill")]),
            (
                "Triggers",
                &[
                    ("fail", "Greece,<none>,Fail,0,1,1,1,0"),
                    ("kill", "Greece,<none>,Kill,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("fail", "1,57,0,0"), // BuildingNotExists index 0 (FACT)
                    ("kill", "1,48,0,0"), // DestroyedByAnything on tagged target
                ],
            ),
            (
                "Actions",
                &[
                    ("fail", &end_action(2, "0")),     // LoserIs(Player)
                    ("kill", "1,54,0,fail,0,0,0,0,A"), // DisableTrigger fail
                ],
            ),
        ]);
        let rules = sections(&[("BuildingTypes", &[("0", "FACT")])]);
        let mut tags = BTreeMap::new();
        tags.insert("10".into(), "obj".into());

        let mut mission = Mission::new(&secs);
        mission.configure_world(Some(&rules), &tags);
        mission.register_owner(10, "Greece");

        let living = vec![pop_unit(10, SIDE_PLAYER, KIND_BASE, 800)];
        let mut battle = rera21_sim::battle::Battle::new(4, 4, living.clone(), vec![false; 16]);
        battle.set_campaign(true);
        mission.observe_population(&living, 0);
        mission.observe_world(&battle, |id| {
            if id == 10 {
                Some(("FACT", false))
            } else {
                None
            }
        });
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, None);
        battle.clear_campaign_events();

        // Real script destroy: unsourced Destroyed raises 48; absence alone would not.
        battle.scenario_destroy(&[10]);
        assert!(
            battle.campaign_events().iter().any(|e| matches!(
                e,
                rera21_sim::battle::CampaignEvent::Destroyed {
                    id: 10,
                    attacker: 0
                }
            )),
            "scenario_destroy must record unsourced Destroyed"
        );
        mission.observe_population(&[], 0);
        mission.observe_world(&battle, |_| None);
        let _ = mission.advance(1);
        assert_eq!(
            mission.status().winner,
            None,
            "destroy must disable fail before BuildingNotExists can lose"
        );
    }

    #[test]
    fn guidance_cues_41_114_115_and_reject_invalid() {
        let mut ok = cue_mission("3,41,0,0,0,0,0,0,A,114,0,2,0,0,0,0,A,115,0,GAPOWR,0,0,0,0,45");
        let _ = ok.advance(0);
        let cues = ok.status().cues;
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].kind, 41);
        assert_eq!(cues[0].value, "0");
        assert_eq!(cues[0].x, Some(1));
        assert_eq!(cues[0].y, Some(1));
        assert_eq!(cues[0].duration, None);
        assert_eq!(cues[1].kind, 114);
        assert_eq!(cues[1].value, "2");
        assert_eq!(cues[1].x, None);
        assert_eq!(cues[2].kind, 115);
        assert_eq!(cues[2].value, "GAPOWR");
        assert_eq!(cues[2].duration, Some(45));

        // Invalid anim index / tab / blank name / zero duration → no flash duration.
        let mut bad = cue_mission(
            "4,41,0,-1,0,0,0,0,A,114,0,4,0,0,0,0,A,115,0,<none>,0,0,0,0,30,115,0,E1,0,0,0,0,0",
        );
        let _ = bad.advance(0);
        let cues = bad.status().cues;
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, 115);
        assert_eq!(cues[0].value, "E1");
        assert_eq!(cues[0].duration, None);
    }

    #[test]
    fn flash_actions_104_131_bind_once_without_raw_cues() {
        let mut mission = cue_mission("2,104,0,tm,0,0,0,0,20,131,0,GAPOWR,0,0,0,0,30");
        let _ = mission.advance(0);
        assert!(
            mission.status().cues.is_empty(),
            "104/131 must not emit fog-leaking cues"
        );

        // 131 binds only living kind-2 of that type at bind time.
        mission.bind_flashes(
            0,
            [(1u32, 2u8, "gapowr"), (2, 0, "E1"), (3, 2, "GACNST")].into_iter(),
        );
        assert_eq!(mission.flash_until(1), 30);
        assert_eq!(mission.flash_until(2), 0);
        assert_eq!(mission.flash_until(3), 0);

        // Later same-type spawn must not inherit the prior flash.
        mission.bind_flashes(1, [(9u32, 2u8, "GAPOWR")].into_iter());
        assert_eq!(mission.flash_until(9), 0);
        assert_eq!(mission.flash_until(1), 30);

        // Preserve the authored flash duration through mission binding.
        let mut long_flash = cue_mission(&cue_action(131, "FACT", "9999"));
        let _ = long_flash.advance(0);
        long_flash.bind_flashes(0, [(5u32, 2u8, "FACT")].into_iter());
        assert_eq!(long_flash.flash_until(5), 9999);
    }

    #[test]
    fn difficulty_filters_candidates_and_defaults_to_normal() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("te", "0,n,easyOnly"), ("tn", "0,n,normOnly")]),
            (
                "Triggers",
                &[
                    // HOUSE,ATTACHED,NAME,DISABLED,EASY,NORMAL,HARD,_
                    ("easyOnly", "Greece,<none>,n,0,1,0,0,0"),
                    ("normOnly", "Greece,<none>,n,0,0,1,0,0"),
                ],
            ),
            (
                "Events",
                &[("easyOnly", "1,8,0,0"), ("normOnly", "1,8,0,0")],
            ),
            (
                "Actions",
                &[
                    ("easyOnly", &action_line(7, "tm", "A")),
                    ("normOnly", &action_line(7, "tm", "A")),
                ],
            ),
        ]);

        let mut easy = Mission::with_rules(&secs, None, "easy");
        let got = easy.advance(0);
        assert_eq!(got.len(), 1, "easy difficulty fires easy-only trigger");

        let mut normal = Mission::new(&secs);
        let got = normal.advance(0);
        assert_eq!(got.len(), 1, "Mission::new defaults to normal");
        assert!(
            normal.by_id.contains_key("EASYONLY"),
            "out-of-difficulty trigger remains in by_id"
        );
        assert_eq!(
            normal.triggers[normal.by_id["EASYONLY"]].execution_count, 0,
            "easy-only must not fire on normal"
        );

        let mut hard = Mission::with_rules(&secs, None, "hard");
        assert!(hard.advance(0).is_empty(), "neither flag matches hard");
    }

    #[test]
    fn difficulty_blocks_force_and_enable_trigger() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,E2")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("tb", "0,b,body"), ("tc", "0,c,control")]),
            (
                "Triggers",
                &[
                    // Hard-only body, starts disabled.
                    ("body", "Greece,<none>,body,1,0,0,1,0"),
                    ("control", "Greece,<none>,ctrl,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("body", "1,8,0,0"), ("control", "1,8,0,0")]),
            (
                "Actions",
                &[
                    ("body", &action_line(7, "tm", "A")),
                    ("control", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::with_rules(&secs, None, "normal");
        assert!(mission.advance(0).is_empty());
        let body = mission.by_id["BODY"];
        assert!(
            mission.triggers[body].disabled,
            "EnableTrigger must not re-arm out-of-difficulty body"
        );
        assert_eq!(mission.triggers[body].execution_count, 0);
        assert!(mission.advance(1).is_empty());
        assert_eq!(
            mission.triggers[body].execution_count, 0,
            "ForceTrigger must not run out-of-difficulty body"
        );
    }

    #[test]
    fn difficulty_keeps_attached_tag_chain_across_levels() {
        // Tag points at easy-only parent; attached child is normal-only and must
        // still inherit the tag through by_id even though the parent cannot fire.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,DOG")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("chain", "0,n,parent")]),
            (
                "Triggers",
                &[
                    ("parent", "Greece,child,n,0,1,0,0,0"),
                    ("child", "Greece,<none>,n,0,0,1,0,0"),
                ],
            ),
            ("Events", &[("parent", "1,8,0,0"), ("child", "1,8,0,0")]),
            (
                "Actions",
                &[
                    ("parent", &action_line(11, "PARENT", "A")),
                    ("child", &action_line(7, "tm", "A")),
                ],
            ),
            ("CellTags", &[("1001", "chain")]),
        ]);
        let mut mission = Mission::with_rules(&secs, None, "normal");
        assert!(mission.by_id.contains_key("PARENT"));
        assert!(mission.by_id.contains_key("CHILD"));
        let parent = mission.by_id["PARENT"];
        let child = mission.by_id["CHILD"];
        assert_eq!(
            mission.world.repeat(child),
            Some(RepeatMode::OnceAny),
            "attached child inherits tag repeat via chain"
        );
        assert_eq!(mission.world.repeat(parent), Some(RepeatMode::OnceAny));

        let got = mission.advance(0);
        assert_eq!(got.len(), 1, "normal child still fires");
        assert_eq!(got[0].type_id, "DOG");
        assert_eq!(
            mission.triggers[parent].execution_count, 0,
            "easy parent must stay dormant on normal"
        );
        assert_eq!(mission.status().texts.len(), 0);
    }

    #[test]
    fn cross_vertical_line_1_26_0_1_threads_discrete_house_and_order() {
        // Real map event layout: count,kind,paramKind,param → 1,26,0,1 (house 1).
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            (
                "Tags",
                &[
                    ("tc", "0,Cross,cross"),
                    ("tp", "0,Poll,poll"),
                    ("th", "0,Health,health"),
                    ("tb", "0,Bad,bad"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("cross", "Greece,<none>,Cross,0,1,1,1,0"),
                    ("poll", "Greece,<none>,Poll,0,1,1,1,0"),
                    ("health", "Greece,<none>,Health,0,1,1,1,0"),
                    ("bad", "Greece,<none>,Bad,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("cross", "1,26,0,1"),    // CrossesVerticalLine, house Soviets
                    ("poll", "1,12,0,99999"), // CreditsExceed — state poll
                    ("health", "1,38,0,0"),   // FirstDamagedCombat — discrete, no house
                    ("bad", "1,26,0,99"),     // unresolved house id must never satisfy
                ],
            ),
            (
                "Actions",
                &[
                    ("cross", "1,11,0,CROSS,0,0,0,0,A"),
                    ("poll", "1,11,0,POLL,0,0,0,0,A"),
                    ("health", "1,11,0,HEALTH,0,0,0,0,A"),
                    ("bad", "1,11,0,BAD,0,0,0,0,A"),
                ],
            ),
            ("CellTags", &[("1001", "tc")]),
        ]);
        let mission = Mission::new(&secs);
        let cross = mission.by_id["CROSS"];
        let poll = mission.by_id["POLL"];
        let health = mission.by_id["HEALTH"];
        let bad = mission.by_id["BAD"];

        assert!(mission.triggers[cross].event_driven, "26 is discrete");
        assert!(mission.triggers[health].event_driven, "38 is discrete");
        assert!(
            !mission.triggers[poll].event_driven,
            "CreditsExceed stays a state poll"
        );
        assert_eq!(mission.triggers[cross].events[0].kind, 26);
        assert_eq!(mission.triggers[cross].events[0].param, 1);

        let cross_ord = mission
            .run_order
            .iter()
            .position(|&i| i == cross)
            .expect("cross in run_order");
        let health_ord = mission
            .run_order
            .iter()
            .position(|&i| i == health)
            .expect("health in run_order");
        let poll_ord = mission
            .run_order
            .iter()
            .position(|&i| i == poll)
            .expect("poll in run_order");
        assert!(
            cross_ord < poll_ord && health_ord < poll_ord,
            "discrete 26/38 must precede state polls"
        );

        // House 1 resolves; house 99 does not — both stay unsatisfied without a pulse.
        assert!(!mission.world_event_matches(cross, &mission.triggers[cross].events[0]));
        assert!(!mission.world_event_matches(bad, &mission.triggers[bad].events[0]));
        assert!(!mission.conditions_met(cross, 0));
        assert!(!mission.conditions_met(bad, 0));
        assert!(!mission.conditions_met(health, 0));
    }

    #[test]
    fn destroy_tag_70_and_destroy_trigger_12_are_permanent() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[
                    ("shared", "0,Shared,parent"),
                    ("other", "0,Other,other"),
                    ("soft", "0,Soft,soft"),
                    ("kill", "0,Kill,kill"),
                    ("revive", "0,Revive,revive"),
                ],
            ),
            (
                "Triggers",
                &[
                    // Tag `shared` binds parent; attached child inherits.
                    ("parent", "Greece,child,Shared,0,1,1,1,0"),
                    ("child", "Greece,<none>,Shared,0,1,1,1,0"),
                    ("other", "Greece,<none>,Other,0,1,1,1,0"),
                    ("soft", "Greece,<none>,Soft,0,1,1,1,0"),
                    ("kill", "Greece,<none>,Kill,0,1,1,1,0"),
                    ("revive", "Greece,<none>,Revive,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("parent", "1,8,0,0"),
                    ("child", "1,8,0,0"),
                    ("other", "1,8,0,0"),
                    ("soft", "1,8,0,0"),
                    ("kill", "1,47,0,1"), // after 1s: DestroyTag shared + DestroyTrigger soft
                    ("revive", "1,47,0,2"), // later: Enable+Force parent/child/soft/other
                ],
            ),
            (
                "Actions",
                &[
                    ("parent", &action_line(7, "tm", "A")),
                    ("child", &action_line(7, "tm", "A")),
                    ("other", &action_line(7, "tm", "A")),
                    ("soft", &action_line(7, "tm", "A")),
                    // Real layout: DestroyTag P2 = tag id; DestroyTrigger P2 = trigger id.
                    ("kill", "2,70,0,shared,0,0,0,0,A,12,0,soft,0,0,0,0,A"),
                    (
                        "revive",
                        "8,53,0,parent,0,0,0,0,A,22,0,parent,0,0,0,0,A,53,0,child,0,0,0,0,A,22,0,child,0,0,0,0,A,53,0,soft,0,0,0,0,A,22,0,soft,0,0,0,0,A,53,0,other,0,0,0,0,A,22,0,other,0,0,0,0,A",
                    ),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let parent = mission.by_id["PARENT"];
        let child = mission.by_id["CHILD"];
        let other = mission.by_id["OTHER"];
        let soft = mission.by_id["SOFT"];
        let n_before = mission.triggers.len();

        // Tick 0: AnyEvent bodies fire once (OnceAny → finished, not destroyed).
        let t0 = mission.advance(0);
        assert_eq!(t0.len(), 4, "parent/child/other/soft reinforce once");
        assert!(mission.triggers[parent].finished);
        assert!(!mission.triggers[parent].destroyed);
        assert!(mission.triggers[soft].finished);
        assert!(!mission.triggers[soft].destroyed);

        // Tick 16: DestroyTag(shared) + DestroyTrigger(soft); indices stay put.
        assert!(mission.advance(16).is_empty());
        assert_eq!(
            mission.triggers.len(),
            n_before,
            "destroy keeps index order"
        );
        assert!(mission.triggers[parent].destroyed);
        assert!(mission.triggers[child].destroyed);
        assert!(mission.triggers[soft].destroyed);
        assert!(
            !mission.triggers[other].destroyed,
            "negative: unrelated tag survives DestroyTag"
        );
        assert!(mission.triggers[other].finished);

        // Tick 31: Enable+Force cannot revive destroyed; OnceAny other stays finished
        // unless Enable clears finished — other was not destroyed, so Enable reopens it.
        let got = mission.advance(31);
        assert!(
            mission.triggers[parent].destroyed && mission.triggers[parent].finished,
            "DestroyTag stays permanent under Enable/Force"
        );
        assert!(
            mission.triggers[child].destroyed && mission.triggers[child].finished,
            "inherited tag destroy stays permanent"
        );
        assert!(
            mission.triggers[soft].destroyed && mission.triggers[soft].finished,
            "DestroyTrigger stays permanent under Enable/Force"
        );
        assert!(
            !mission.triggers[other].destroyed && !mission.triggers[other].finished,
            "Enable may reopen ordinary finished (non-destroyed) triggers"
        );
        assert_eq!(
            got.len(),
            1,
            "only reopened ordinary other may Force-reinforce"
        );
        assert_eq!(got[0].type_id, "E1");
        assert_eq!(mission.triggers[parent].execution_count, 1);
        assert_eq!(mission.triggers[child].execution_count, 1);
        assert_eq!(mission.triggers[soft].execution_count, 1);
        assert!(mission.triggers[other].execution_count >= 2);
    }

    #[test]
    fn disable_trigger_54_still_reopens_via_enable_unlike_destroy() {
        // 54 Disable is temporary; 53 Enable re-arms. Contrasts permanent 12 / 70.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E2")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[
                    ("tb", "0,Body,body"),
                    ("td", "0,Disabler,disabler"),
                    ("te", "0,Enabler,enabler"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("body", "Greece,<none>,Body,0,1,1,1,0"),
                    ("disabler", "Greece,<none>,Disabler,0,1,1,1,0"),
                    ("enabler", "Greece,<none>,Enabler,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("body", "1,36,0,1"),
                    ("disabler", "1,47,0,1"),
                    ("enabler", "1,47,0,2"),
                ],
            ),
            (
                "Actions",
                &[
                    ("body", &action_line(7, "tm", "A")),
                    ("disabler", "2,54,0,body,0,0,0,0,A,56,0,1,0,0,0,0,A"),
                    ("enabler", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let body = mission.by_id["BODY"];
        assert!(mission.advance(0).is_empty());
        assert!(mission.advance(16).is_empty());
        assert!(mission.triggers[body].disabled);
        assert!(!mission.triggers[body].destroyed);
        let got = mission.advance(31);
        assert!(!mission.triggers[body].disabled);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_id, "E2");
    }

    fn once_all_cell_mission() -> (Mission, usize) {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[
                    ("tb", "1,Body,body"), // OnceAll
                    ("te", "0,Enabler,enabler"),
                    ("td", "0,Disabler,disabler"),
                    ("tx", "0,Destroyer,destroyer"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("body", "Greece,<none>,Body,0,1,1,1,0"),
                    ("enabler", "Greece,<none>,Enabler,0,1,1,1,0"),
                    ("disabler", "Greece,<none>,Disabler,0,1,1,1,0"),
                    ("destroyer", "Greece,<none>,Destroyer,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("body", "1,1,0,-1"),     // EnteredBy any
                    ("enabler", "1,47,0,2"),  // scenario 2s
                    ("disabler", "1,47,0,1"), // scenario 1s
                    ("destroyer", "1,47,0,1"),
                ],
            ),
            (
                "Actions",
                &[
                    ("body", &action_line(7, "tm", "A")),
                    ("enabler", "1,53,0,body,0,0,0,0,A"),
                    ("disabler", "1,54,0,body,0,0,0,0,A"),
                    ("destroyer", "1,12,0,body,0,0,0,0,A"),
                ],
            ),
            ("CellTags", &[("1001", "tb"), ("2002", "tb")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let body = mission.by_id["BODY"];
        (mission, body)
    }

    fn move_unit(id: u32, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side: SIDE_PLAYER,
            x,
            y,
            hp: 100,
            kind: rera21_sim::battle::KIND_INFANTRY,
        }
    }

    #[test]
    fn enable_53_restarts_finished_once_all_without_resetting_diagnostics() {
        let (mut mission, body) = once_all_cell_mission();
        mission.register_owner(1, "Greece");
        // Only the 2s Enable helper should run after finish.
        let disabler = mission.by_id["DISABLER"];
        let destroyer = mission.by_id["DESTROYER"];
        mission.triggers[disabler].disabled = true;
        mission.triggers[destroyer].disabled = true;
        let fog = vec![false; 20 * 20];
        let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
        mission.observe_world(&seed, |_| Some(("E1", false)));
        assert!(mission.advance(0).is_empty());

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(1).is_empty(), "one cell still open");

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        let got = mission.advance(2);
        assert_eq!(got.len(), 1);
        assert!(mission.triggers[body].finished);
        assert_eq!(mission.triggers[body].execution_count, 1);

        // Enable at scenario 2s; rebuilds OnceAll, keeps execution_count.
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(31).is_empty());
        assert!(!mission.triggers[body].finished);
        assert!(!mission.triggers[body].disabled);
        assert_eq!(
            mission.triggers[body].execution_count, 1,
            "Enable must not reset cumulative diagnostics"
        );

        // Re-enter both cells for a second fire.
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(32).is_empty());
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(33).is_empty());
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
        mission.observe_world(&b, |_| Some(("E1", false)));
        let got = mission.advance(34);
        assert_eq!(got.len(), 1, "finished OnceAll must re-arm fully");
        assert_eq!(mission.triggers[body].execution_count, 2);
    }

    #[test]
    fn enable_53_mid_disable_keeps_once_all_progress() {
        let (mut mission, body) = once_all_cell_mission();
        mission.register_owner(1, "Greece");
        // Disable the permanent destroyer so only disabler/enabler run.
        let destroyer = mission.by_id["DESTROYER"];
        mission.triggers[destroyer].disabled = true;

        let fog = vec![false; 20 * 20];
        let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
        mission.observe_world(&seed, |_| Some(("E1", false)));
        assert!(mission.advance(0).is_empty());

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(1).is_empty());
        assert!(!mission.triggers[body].finished);

        // Mid Disable at 1s, then Enable at 2s — deducted cell must stay gone.
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(16).is_empty());
        assert!(mission.triggers[body].disabled);

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(31).is_empty());
        assert!(!mission.triggers[body].disabled);
        assert!(!mission.triggers[body].finished);

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
        mission.observe_world(&b, |_| Some(("E1", false)));
        let got = mission.advance(32);
        assert_eq!(
            got.len(),
            1,
            "mid-Disable Enable must keep prior OnceAll debit"
        );
        assert!(mission.triggers[body].finished);
    }

    #[test]
    fn enable_53_cannot_wake_destroyed_once_all() {
        let (mut mission, body) = once_all_cell_mission();
        mission.register_owner(1, "Greece");
        // Only destroyer + enabler; leave disabler off.
        let disabler = mission.by_id["DISABLER"];
        mission.triggers[disabler].disabled = true;

        let fog = vec![false; 20 * 20];
        let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
        mission.observe_world(&seed, |_| Some(("E1", false)));
        assert!(mission.advance(0).is_empty());

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(1).is_empty());

        // Permanent destroy at 1s, Enable at 2s must not revive.
        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(16).is_empty());
        assert!(mission.triggers[body].destroyed);

        let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
        mission.observe_world(&b, |_| Some(("E1", false)));
        assert!(mission.advance(31).is_empty());
        assert!(
            mission.triggers[body].destroyed && mission.triggers[body].finished,
            "Enable must not wake permanently destroyed OnceAll"
        );
    }

    #[test]
    fn produce_events_fire_mission_actions_without_cross_swallow() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            (
                "Tags",
                &[
                    ("tv", "0,Veh,veh"),
                    ("ti", "0,Inf,inf"),
                    ("ta", "0,Air,air"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("veh", "Greece,<none>,Veh,0,1,1,1,0"),
                    ("inf", "Greece,<none>,Inf,0,1,1,1,0"),
                    ("air", "Greece,<none>,Air,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("veh", "1,20,0,1"), // APC index 1
                    ("inf", "1,21,0,1"), // E2 index 1
                    ("air", "1,22,0,1"), // BEAG index 1
                ],
            ),
            (
                "Actions",
                &[
                    ("veh", "1,11,0,VEHICLE_OK,0,0,0,0,A"),
                    ("inf", "1,11,0,INFANTRY_OK,0,0,0,0,A"),
                    ("air", "1,11,0,AIR_OK,0,0,0,0,A"),
                ],
            ),
        ]);
        let rules = sections(&[
            ("VehicleTypes", &[("0", "HTK"), ("5", "APC"), ("1", "HTK")]),
            ("InfantryTypes", &[("0", "E1"), ("4", "E2")]),
            ("AircraftTypes", &[("0", "ORCA"), ("8", "BEAG")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(Some(&rules), &BTreeMap::new());
        let fog = vec![false; 20 * 20];
        let seed = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: rera21_sim::battle::KIND_INFANTRY,
            }],
            fog.clone(),
        );
        mission.register_owner(1, "Greece");
        mission.observe_world(&seed, |_| Some(("E1", false)));
        assert!(mission.advance(0).is_empty());

        // Same tick: new APC + E2 + BEAG; all three conditions must fire.
        mission.register_owner(2, "Greece");
        mission.register_owner(3, "Greece");
        mission.register_owner(4, "Greece");
        let live = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 0,
                    y: 0,
                    hp: 100,
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 0,
                    hp: 240,
                    kind: rera21_sim::battle::KIND_TANK,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 0,
                    hp: 100,
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                Unit {
                    id: 4,
                    side: SIDE_PLAYER,
                    x: 3,
                    y: 0,
                    hp: 240,
                    kind: rera21_sim::battle::KIND_TANK,
                },
            ],
            fog,
        );
        mission.observe_world(&live, |id| match id {
            1 => Some(("E1", false)),
            2 => Some(("APC", false)),
            3 => Some(("E2", false)),
            4 => Some(("BEAG", true)),
            _ => None,
        });
        let got = mission.advance(1);
        assert!(got.is_empty(), "produce fires texts, not arrivals");
        let status = mission.status();
        assert!(status.texts.iter().any(|t| t == "VEHICLE_OK"));
        assert!(status.texts.iter().any(|t| t == "INFANTRY_OK"));
        assert!(status.texts.iter().any(|t| t == "AIR_OK"));
    }

    #[test]
    fn comes_near_waypoint_mission_fires_on_real_enter() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("5", "7008")]), // (8,7)
            ("Tags", &[("tn", "0,Near,near")]),
            ("Triggers", &[("near", "Greece,<none>,Near,0,1,1,1,0")]),
            ("Events", &[("near", "1,34,0,5")]),
            ("Actions", &[("near", "1,11,0,NEAR_OK,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let fog = vec![false; 20 * 20];
        let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
        mission.register_owner(1, "Greece");
        mission.observe_world(&seed, |_| Some(("E1", false)));
        assert!(mission.advance(0).is_empty());
        assert!(mission.status().texts.is_empty());

        // Spawn already on waypoint — birth must not fire.
        let birth = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![move_unit(1, 0, 0), move_unit(2, 8, 7)],
            fog.clone(),
        );
        mission.register_owner(2, "Greece");
        mission.observe_world(&birth, |_| Some(("E1", false)));
        assert!(mission.advance(1).is_empty());
        assert!(mission.status().texts.is_empty(), "birth ignored");

        // Real walk onto (8,7).
        let enter = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![move_unit(1, 8, 7), move_unit(2, 8, 7)],
            fog,
        );
        mission.observe_world(&enter, |_| Some(("E1", false)));
        assert!(mission.advance(2).is_empty());
        assert!(
            mission.status().texts.iter().any(|t| t == "NEAR_OK"),
            "real EnterTile near waypoint must fire"
        );
    }

    #[test]
    fn tick_teams_change_house_center_view_and_flash_via_mission_entry() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Cuba", &[("Country", "Consortium"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
            ),
            ("ScriptTypes", &[("0", "scTeam")]),
            (
                "scTeam",
                &[
                    ("0", "34,4"), // CenterViewOnTeam
                    ("1", "50,9"), // Flash
                    ("2", "20,2"), // ChangeHouse → Cuba (same side, different House)
                    ("3", "5,2"),  // stay live for snapshot
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scTeam")]),
        ]);
        let mut mission = Mission::new(&secs);
        let group = mission.scripted.start("tm", 1);
        assert_ne!(group, 0);
        let mut battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 1,
                    side: 1,
                    x: 6,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                rera21_sim::battle::Unit {
                    id: 2,
                    side: 1,
                    x: 7,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        mission.bind_arrival(group, 1);
        mission.bind_arrival(group, 2);
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Soviets");

        let tick = battle.tick_count();
        mission.tick_teams(&mut battle);

        let cues = &mission.status().cues;
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, 48);
        assert_eq!(cues[0].value, "4");
        assert_eq!(cues[0].x, Some(6));
        assert_eq!(cues[0].y, Some(5));

        assert_eq!(mission.flash_until(1), tick.saturating_add(9));
        assert_eq!(mission.flash_until(2), tick.saturating_add(9));
        assert!(mission.owns(1, "Cuba"));
        assert!(mission.owns(2, "Cuba"));
        assert_eq!(battle.units().iter().find(|u| u.id == 1).unwrap().side, 1);
        assert!(mission.scripted.busy(1));
        assert!(mission.scripted.group_alive(group));
    }

    #[test]
    fn tick_teams_flash_param_zero_arms_click_pulse_not_map_duration() {
        // Script 50 with param 0: one snapshot click pulse (exclusive end tick+1).
        // Must not follow map actions 104/131 (positive duration only / no-op on 0).
        // Instance-bound limiting is covered in scripts tests; this gates the Mission entry.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("ScriptTypes", &[("0", "scPulse")]),
            ("scPulse", &[("0", "50,0"), ("1", "5,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scPulse")]),
        ]);
        let mut mission = Mission::new(&secs);
        let pulse_g = mission.scripted.start("tm", 1);
        assert_ne!(pulse_g, 0);
        let mut battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 1,
                    side: 1,
                    x: 4,
                    y: 4,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                rera21_sim::battle::Unit {
                    id: 2,
                    side: 1,
                    x: 5,
                    y: 4,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        mission.bind_arrival(pulse_g, 1);
        mission.bind_arrival(pulse_g, 2);
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Soviets");

        let tick = battle.tick_count();
        mission.tick_teams(&mut battle);

        assert_eq!(mission.flash_until(1), tick.saturating_add(1));
        assert_eq!(mission.flash_until(2), tick.saturating_add(1));
        assert_eq!(mission.flash_until(99), 0, "unbound id stays dark");
        assert!(
            mission.status().cues.is_empty(),
            "param-0 flash must not emit coordinate cues"
        );
    }

    #[test]
    fn tick_teams_change_house_sees_late_register_slot_and_exact_owner() {
        // Simulates house_by_id ahead of pop slots (countries resolve / late register):
        // copied Teams tables would miss the new slot; ScriptFx borrows Mission truth.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("ScriptTypes", &[("0", "scLate")]),
            (
                "scLate",
                &[
                    ("0", "20,9"), // ChangeHouse → LateHouse (id injected below)
                    ("1", "5,2"),
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scLate")]),
        ]);
        let mut mission = Mission::new(&secs);
        // House id present, but no pop slot until late register_owner.
        mission.house_by_id.insert(9, "LATEHOUSE".into());

        let group = mission.scripted.start("tm", 1);
        assert_ne!(group, 0);
        let mut battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 1,
                    side: 1,
                    x: 4,
                    y: 4,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                rera21_sim::battle::Unit {
                    id: 2,
                    side: 1,
                    x: 5,
                    y: 4,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        mission.bind_arrival(group, 1);
        mission.bind_arrival(group, 2);
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Soviets");
        let soviets_slot = *mission.owner_by_unit.get(&1).expect("soviets owner");

        // Unrecognized target (id 9 has no pop slot yet): owners and side stay put.
        mission.tick_teams(&mut battle);
        assert_eq!(mission.owner_by_unit.get(&1), Some(&soviets_slot));
        assert_eq!(mission.owner_by_unit.get(&2), Some(&soviets_slot));
        assert_eq!(battle.units().iter().find(|u| u.id == 1).unwrap().side, 1);
        assert!(
            mission.scripted.group_alive(group),
            "unresolved ChangeHouse still advances into Guard"
        );

        // Late register creates the valid slot; next instance must see Mission truth.
        mission.register_owner(3, "LateHouse");
        let late_slot = *mission
            .house_pop_index
            .get("LATEHOUSE")
            .expect("late pop slot");
        assert_ne!(late_slot, soviets_slot);

        let again = mission.scripted.start("tm", 1);
        assert_ne!(again, 0);
        battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 11,
                    side: 1,
                    x: 6,
                    y: 6,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                rera21_sim::battle::Unit {
                    id: 12,
                    side: 1,
                    x: 7,
                    y: 6,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        mission.bind_arrival(again, 11);
        mission.bind_arrival(again, 12);
        mission.register_owner(11, "Soviets");
        mission.register_owner(12, "Soviets");

        // Exact owner: only bound members move to the late slot; same-side transfer.
        mission.tick_teams(&mut battle);
        assert_eq!(mission.owner_by_unit.get(&11), Some(&late_slot));
        assert_eq!(mission.owner_by_unit.get(&12), Some(&late_slot));
        assert!(mission.owns(11, "LateHouse"));
        assert!(mission.owns(12, "LateHouse"));
        assert_eq!(
            battle.units().iter().find(|u| u.id == 11).unwrap().side,
            1,
            "LateHouse is non-player → enemy side retained"
        );
        // Prior instance owners untouched by the second team's ChangeHouse.
        assert_eq!(mission.owner_by_unit.get(&1), Some(&soviets_slot));
        assert_eq!(mission.owner_by_unit.get(&2), Some(&soviets_slot));
        assert!(mission.scripted.busy(11));
    }

    #[test]
    fn tick_teams_enter_nearest_occupiable_via_mission_entry() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("ScriptTypes", &[("0", "scEnter")]),
            (
                "scEnter",
                &[
                    ("0", "64,0"), // EnterNearestOccupiableBuilding
                    ("1", "39,5"),
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scEnter")]),
        ]);
        let mut mission = Mission::new(&secs);
        let group = mission.scripted.start("tm", 1);
        assert_ne!(group, 0);
        let mut battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 10,
                    side: rera21_sim::battle::SIDE_NEUTRAL,
                    x: 5,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_BASE),
                    kind: rera21_sim::battle::KIND_BASE,
                },
                rera21_sim::battle::Unit {
                    id: 1,
                    side: 1,
                    x: 4,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
                rera21_sim::battle::Unit {
                    id: 2,
                    side: 1,
                    x: 6,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        assert!(battle.configure_quarters(
            10,
            rera21_sim::battle::Quarters {
                capacity: 2,
                map_garrison: true,
                red_percent: 25,
                ..rera21_sim::battle::Quarters::default()
            },
        ));
        assert!(battle.configure_quarters(
            1,
            rera21_sim::battle::Quarters {
                occupier: true,
                ..rera21_sim::battle::Quarters::default()
            },
        ));
        assert!(battle.configure_quarters(
            2,
            rera21_sim::battle::Quarters {
                occupier: true,
                ..rera21_sim::battle::Quarters::default()
            },
        ));
        mission.bind_arrival(group, 1);
        mission.bind_arrival(group, 2);
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Soviets");

        mission.tick_teams(&mut battle);
        assert_eq!(battle.garrison_target_of(1), Some(10));
        assert_eq!(battle.garrison_target_of(2), Some(10));
        assert!(
            !mission.scripted.group_alive(group),
            "all members detached → instance released"
        );
        assert!(!mission.scripted.busy(1));
        assert!(!mission.scripted.busy(2));
        // Player garrison auth stays closed for enemy occupants.
        assert!(!battle.can_garrison(&[1], 10));
        battle.tick();
        assert!(battle.is_carried(1));
        assert!(battle.is_carried(2));
        assert_eq!(battle.units().iter().find(|u| u.id == 10).unwrap().side, 1);
    }

    #[test]
    fn tick_teams_with_deploy_none_compatible_with_tick_teams() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("ScriptTypes", &[("0", "scEnter")]),
            ("scEnter", &[("0", "64,0"), ("1", "39,5")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scEnter")]),
        ]);
        let mut mission = Mission::new(&secs);
        let group = mission.scripted.start("tm", 1);
        let mut battle = rera21_sim::battle::Battle::new(
            20,
            20,
            vec![
                rera21_sim::battle::Unit {
                    id: 10,
                    side: rera21_sim::battle::SIDE_NEUTRAL,
                    x: 5,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_BASE),
                    kind: rera21_sim::battle::KIND_BASE,
                },
                rera21_sim::battle::Unit {
                    id: 1,
                    side: 1,
                    x: 4,
                    y: 5,
                    hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                    kind: rera21_sim::battle::KIND_INFANTRY,
                },
            ],
            vec![false; 20 * 20],
        );
        battle.set_campaign(true);
        assert!(battle.configure_quarters(
            10,
            rera21_sim::battle::Quarters {
                capacity: 2,
                map_garrison: true,
                red_percent: 25,
                ..rera21_sim::battle::Quarters::default()
            },
        ));
        assert!(battle.configure_quarters(
            1,
            rera21_sim::battle::Quarters {
                occupier: true,
                ..rera21_sim::battle::Quarters::default()
            },
        ));
        mission.bind_arrival(group, 1);
        mission.register_owner(1, "Soviets");
        mission.tick_teams_with_deploy(&mut battle, None);
        assert_eq!(battle.garrison_target_of(1), Some(10));
    }

    #[test]
    fn known_owner_differs_requires_registered_houses() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        assert!(
            !mission.known_owner_differs(1, "Soviets"),
            "unregistered old owner"
        );
        mission.register_owner(1, "Greece");
        assert!(!mission.known_owner_differs(1, ""));
        assert!(!mission.known_owner_differs(1, "<none>"));
        assert!(
            !mission.known_owner_differs(1, "UnknownHouse"),
            "invalid new name"
        );
        assert!(
            !mission.known_owner_differs(1, "Greeks"),
            "alias of the same house is not a change"
        );
        assert!(mission.known_owner_differs(1, "Soviets"));
        assert!(mission.known_owner_differs(1, "soviets"));
    }

    #[test]
    fn ambient_actions_drive_field_globals_targets_and_cues() {
        // 0.0f bits → rate wait 0; 0.5f bits → step 500 milli.
        const RATE_ZERO_BITS: &str = "0";
        const STEP_HALF_BITS: &str = "1056964608";
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Triggers", &[("light", "Greece,<none>,Light,0,1,1,1,0")]),
            ("Events", &[("light", "1,8,0,0")]),
            (
                "Actions",
                &[(
                    "light",
                    &format!(
                        "5,71,0,{STEP_HALF_BITS},0,0,0,0,A,72,0,{RATE_ZERO_BITS},0,0,0,0,A,73,0,50,0,0,0,0,A,142,0,30,0,0,0,0,A,144,0,75,0,0,0,0,A"
                    ),
                )],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let map = rera21_sim::battle::LightingState {
            ambient: 1000,
            red: 1000,
            green: 1000,
            blue: 1000,
        };
        let ion = rera21_sim::battle::LightingState {
            ambient: 870,
            red: 300,
            green: 400,
            blue: 750,
        };
        mission.set_map_lighting_profiles(map, ion);
        let mut battle = rera21_sim::battle::Battle::new(4, 4, vec![], vec![false; 16]);
        battle.field_set_globals(rera21_sim::battle::FieldGlobals {
            ambient_change_rate_1000: 100,
            ambient_change_step_1000: 10,
        });
        battle.field_set_lighting(map);

        let _ = mission.advance(0);
        mission.apply_pending_lighting(&mut battle);

        let g = battle.field_globals();
        assert_eq!(g.ambient_change_rate_1000, 0);
        assert_eq!(g.ambient_change_step_1000, 500);
        assert!(battle.field_lighting_pending());

        let cues = mission.status().cues;
        assert!(
            cues.iter().any(|c| c.kind == 142 && c.value == "3000"),
            "retint red cue"
        );
        assert!(
            cues.iter().any(|c| c.kind == 144 && c.value == "7500"),
            "retint blue cue"
        );

        // rate 0 → step 500: ambient 1000→500 (done); red 1000→500 (→300);
        // Blue is already within one step. Clamp to its target without overshoot.
        battle.tick_field();
        let lit = battle.field_lighting();
        assert_eq!(lit.ambient, 500);
        assert_eq!(lit.red, 500);
        assert_eq!(lit.blue, 750);
        assert!(battle.field_lighting_pending());
        battle.tick_field();
        let lit = battle.field_lighting();
        assert_eq!(lit.red, 300);
        assert_eq!(lit.blue, 750);
        assert!(!battle.field_lighting_pending());
    }

    #[test]
    fn ion_storm_snap_and_expire_restore_map_lighting() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Triggers", &[("storm", "Greece,<none>,Storm,0,1,1,1,0")]),
            ("Events", &[("storm", "1,8,0,0")]),
            ("Actions", &[("storm", "1,44,0,3,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        let map = rera21_sim::battle::LightingState::default();
        let ion = rera21_sim::battle::LightingState {
            ambient: 870,
            red: 300,
            green: 400,
            blue: 750,
        };
        mission.set_map_lighting_profiles(map, ion);
        let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        battle.field_set_lighting(map);

        let _ = mission.advance(0);
        mission.apply_ion_storm_lighting(true, &mut battle);
        assert_eq!(battle.field_lighting(), ion);
        assert!(mission.ion_storm_active(0));
        assert!(mission.ion_storm_active(2));
        assert!(!mission.ion_storm_active(3));

        mission.expire_ion_storm_lighting(2, &mut battle);
        assert_eq!(battle.field_lighting(), ion, "still inside duration");
        mission.expire_ion_storm_lighting(3, &mut battle);
        assert_eq!(battle.field_lighting(), map);
        assert!(!mission.ion_storm_active(3));
    }

    #[test]
    fn ambient_edge_detects_brightening_above_daylight() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            (
                "Triggers",
                &[
                    ("brighten", "Greece,<none>,Brighten,0,1,1,1,0"),
                    ("edge", "Greece,<none>,Edge,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("brighten", "1,8,0,0"), ("edge", "1,46,0,125")]),
            (
                "Actions",
                &[
                    (
                        "brighten",
                        "3,72,0,0,0,0,0,0,A,71,0,1056964608,0,0,0,0,A,73,0,150,0,0,0,0,A",
                    ),
                    ("edge", "1,11,0,Above,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        battle.field_set_globals(rera21_sim::battle::FieldGlobals {
            ambient_change_rate_1000: 0,
            ambient_change_step_1000: 500,
        });
        battle.field_set_lighting(rera21_sim::battle::LightingState::default());

        mission.sync_ambient_from_field(&battle);
        mission.clear_condition_pulses();

        let _ = mission.advance(0);
        mission.apply_pending_lighting(&mut battle);
        battle.tick_field();
        mission.sync_ambient_from_field(&battle);
        let _ = mission.advance(1);
        assert!(
            mission.triggers[1].execution_count >= 1,
            "ambient-above edge must fire after field reaches 150%"
        );
    }

    #[test]
    fn ambient_edge_uses_live_field_sample() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            (
                "Triggers",
                &[
                    ("dim", "Greece,<none>,Dim,0,1,1,1,0"),
                    ("edge", "Greece,<none>,Edge,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("dim", "1,8,0,0"), ("edge", "1,45,0,80")]),
            (
                "Actions",
                &[
                    (
                        "dim",
                        "3,72,0,0,0,0,0,0,A,71,0,1056964608,0,0,0,0,A,73,0,50,0,0,0,0,A",
                    ),
                    ("edge", "1,11,0,Below,0,0,0,0,A"),
                ],
            ),
        ]);
        let mut mission = Mission::new(&secs);
        let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        battle.field_set_globals(rera21_sim::battle::FieldGlobals {
            ambient_change_rate_1000: 0,
            ambient_change_step_1000: 500,
        });
        battle.field_set_lighting(rera21_sim::battle::LightingState::default());

        mission.sync_ambient_from_field(&battle);
        mission.clear_condition_pulses();

        let _ = mission.advance(0);
        mission.apply_pending_lighting(&mut battle);
        battle.tick_field();
        mission.sync_ambient_from_field(&battle);
        let _ = mission.advance(1);
        assert!(
            mission.triggers[1].execution_count >= 1,
            "ambient-below edge must fire after field reaches 50%"
        );
    }
}
