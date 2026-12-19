//! Campaign House AI: AITriggerTypes switches, conditions, weights, and team picks.
//!
//! Parses map / rules `[AITriggerTypes]` (+ Enable), evaluates ownership / cash /
//! power / super-ready conditions, weight-selects a team, and emits CreateTeam
//! intents for [`super::recruit::Recruiter`]. Preferred targets and dynamic
//! enemy (anger) live here by house name; sim [`Battle`] side overlays are
//! applied by the match parent via the published wiring API below.
//!
//! # Upper-layer wiring (mission.rs / actions / battle effects)
//!
//! | Call | When |
//! | --- | --- |
//! | `Recruiter::set_ai_triggers(house, on)` | actions 74 / 75 → `acts` + here |
//! | `Recruiter::set_ai_ratio(house, ratio)` | action 76 → `acts` + here |
//! | `Recruiter::set_preferred_target(house, ty)` | action 35 → `acts` + here |
//! | `Recruiter::set_preferred_cell(house, cell)` | actions 135 / 136 (`y*1000+x`) |
//! | `Recruiter::make_ally` / `make_enemy` | actions 37 / 38 (+ map Allies= seed) |
//! | `Recruiter::set_production` / `set_autocreate` | actions 3 / 13 → plans / Autocreate |
//! | `Recruiter::set_difficulty` / `configure_general` | `Mission::with_rules` |
//! | `Recruiter::observe_house` | credits / power / iron·chrono nearly via Mission |
//! | `Recruiter::record_team_outcome` | instance release (Success latch) / pending DestroyTeam |
//! | `HouseAi::pick` + Autocreate | queued inside `Recruiter::run` |

use std::collections::{HashMap, HashSet};

use super::Sections;

const MAX_TRIGGERS: usize = 512;
const MAX_HOUSES: usize = 64;
const MAX_TEAM_NAMES: usize = 512;
const CONDITION_HEX_LEN: usize = 64;
/// Weight that forces exclusive selection (baseline priority band).
const WEIGHT_PRIORITY: i32 = 5000;
/// Default TeamDelays (campaign complement: player easy → AI hard row).
const DEFAULT_TEAM_DELAYS: [u32; 3] = [2000, 2500, 3500];
const DEFAULT_TOTAL_AI_TEAM_CAP: [u32; 3] = [30, 30, 30];
const DEFAULT_MIN_DEFENSE: [u32; 3] = [1, 1, 1];
const DEFAULT_MAX_DEFENSE: [u32; 3] = [2, 2, 2];
const DEFAULT_SUCCESS_DELTA: i32 = 1;
const DEFAULT_FAILURE_DELTA: i32 = -1;
const DEFAULT_TRACK_COEFF: i32 = 1;

/// Campaign difficulty row for AI vectors (house indexes hardest-first complement).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AiDifficulty {
    Easy,
    Medium,
    Hard,
}

impl AiDifficulty {
    pub(crate) fn from_mask_label(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "easy" => Self::Easy,
            "hard" => Self::Hard,
            _ => Self::Medium,
        }
    }

    /// Player difficulty → AI row (campaign: complement).
    fn ai_row(self) -> usize {
        match self {
            Self::Hard => 0,
            Self::Medium => 1,
            Self::Easy => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Comparator {
    Less = 0,
    LessOrEqual = 1,
    Equal = 2,
    GreaterOrEqual = 3,
    Greater = 4,
    NotEqual = 5,
}

impl Comparator {
    fn from_i32(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Less),
            1 => Some(Self::LessOrEqual),
            2 => Some(Self::Equal),
            3 => Some(Self::GreaterOrEqual),
            4 => Some(Self::Greater),
            5 => Some(Self::NotEqual),
            _ => None,
        }
    }

    fn test(self, value: i32, operand: i32) -> bool {
        match self {
            Self::Less => value < operand,
            Self::LessOrEqual => value <= operand,
            Self::Equal => value == operand,
            Self::GreaterOrEqual => value >= operand,
            Self::Greater => value > operand,
            Self::NotEqual => value != operand,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConditionKind {
    None = -1,
    EnemyOwns = 0,
    HouseOwns = 1,
    EnemyPowerYellow = 2,
    EnemyPowerRed = 3,
    EnemyCashExceeds = 4,
    IronNearly = 5,
    ChronoNearly = 6,
    NeutralOwns = 7,
}

impl ConditionKind {
    fn from_i32(v: i32) -> Option<Self> {
        match v {
            -1 => Some(Self::None),
            0 => Some(Self::EnemyOwns),
            1 => Some(Self::HouseOwns),
            2 => Some(Self::EnemyPowerYellow),
            3 => Some(Self::EnemyPowerRed),
            4 => Some(Self::EnemyCashExceeds),
            5 => Some(Self::IronNearly),
            6 => Some(Self::ChronoNearly),
            7 => Some(Self::NeutralOwns),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Condition {
    kind: ConditionKind,
    /// Interned type index (shared with Recruiter); absent for non-owns conditions.
    object: Option<u32>,
    cmp: Option<(Comparator, i32)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct DiffFlags {
    easy: bool,
    medium: bool,
    hard: bool,
}

#[derive(Clone, Debug)]
struct TriggerDef {
    id: String,
    primary_team: String,
    secondary_team: Option<String>,
    owner: String,
    condition: Condition,
    weight_current: i32,
    weight_min: i32,
    weight_max: i32,
    side_index: i32,
    base_defense: bool,
    skirmish: bool,
    difficulties: DiffFlags,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct WeightRecord {
    weight: i32,
    attempts: u32,
    successes: u32,
}

#[derive(Clone, Debug)]
struct TeamMeta {
    house: String,
    max: i32,
    base_defense: bool,
}

/// Per-house runtime observation supplied each tick (no heap in hot path beyond maps).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HouseObs {
    pub credits: i32,
    /// power - drain (yellow < 100, red < 0).
    pub power_surplus: i32,
    pub iron_nearly: bool,
    pub chrono_nearly: bool,
    /// Country side 0..=2 for trigger sideIndex (1..=3 authored).
    pub country_side: u8,
    /// Alive / pending AI teams owned by this house.
    pub team_total: u32,
    pub team_defense: u32,
}

/// One weighted CreateTeam pick for the recruiter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TeamPick {
    pub trigger_id: String,
    pub team_id: String,
    pub house: String,
}

/// Deterministic House AI trigger engine.
pub(crate) struct HouseAi {
    triggers: Vec<TriggerDef>,
    /// Normalized trigger id → index.
    by_id: HashMap<String, usize>,
    /// TeamType metadata for caps / defense flags.
    teams: HashMap<String, TeamMeta>,
    /// House → AITriggersBegin enabled (absent = inactive for campaign).
    ai_on: HashMap<String, bool>,
    /// House → RatioOfAITriggerTeams (default 100).
    ratio: HashMap<String, i32>,
    /// House → PreferredTarget type.
    preferred_target: HashMap<String, i32>,
    /// House → preferred cell index (map cell).
    preferred_cell: HashMap<String, u32>,
    /// House → anger enemy house key.
    anger: HashMap<String, String>,
    /// Unordered ally pairs.
    alliances: HashSet<(String, String)>,
    production: HashSet<String>,
    autocreate: HashSet<String>,
    weights: HashMap<String, WeightRecord>,
    /// House → next eligible tick.
    next_tick: HashMap<String, u32>,
    /// House → last observation.
    obs: HashMap<String, HouseObs>,
    /// `(house_pop_slot, type_idx)` → living count (filled by `note_type_count`).
    type_counts: HashMap<(u32, u32), u32>,
    /// TeamType key → reserved (active + pending + waiting) for Max quotas.
    team_reserved: HashMap<String, u32>,
    /// Neutral / civilian pop slots (resolved each pick from house_order / slots).
    neutral_slots: [Option<u32>; 2],
    difficulty: AiDifficulty,
    team_delays: [u32; 3],
    total_cap: [u32; 3],
    min_defense: [u32; 3],
    max_defense: [u32; 3],
    use_min_defense: bool,
    success_delta: i32,
    failure_delta: i32,
    track_coeff: i32,
    /// Scratch: eligible trigger indices.
    eligible: Vec<usize>,
    /// Scratch: picks for this tick.
    picks: Vec<TeamPick>,
    /// Houses that freed a TotalAITeamCap slot by dropping a defense team this pick.
    /// Forces `defense_full` so the freed slot goes to a non-defense pick.
    forced_defense_full: HashSet<String>,
    /// Deterministic RNG state (xorshift32); seeded once.
    rng: u32,
}

impl HouseAi {
    /// Parse AITriggerTypes / Enable / TeamTypes from mission (+ optional rules) sections.
    ///
    /// Condition object names intern into the shared Recruiter type tables so ownership
    /// counts use one stable numeric key space (no per-tick string rebuild).
    pub(crate) fn new(
        sections: &Sections,
        rule_sections: Option<&Sections>,
        type_index: &mut HashMap<String, u32>,
        type_names: &mut Vec<String>,
    ) -> Self {
        let mut ai = Self {
            triggers: Vec::new(),
            by_id: HashMap::new(),
            teams: HashMap::new(),
            ai_on: HashMap::new(),
            ratio: HashMap::new(),
            preferred_target: HashMap::new(),
            preferred_cell: HashMap::new(),
            anger: HashMap::new(),
            alliances: HashSet::new(),
            production: HashSet::new(),
            autocreate: HashSet::new(),
            weights: HashMap::new(),
            next_tick: HashMap::new(),
            obs: HashMap::new(),
            type_counts: HashMap::new(),
            team_reserved: HashMap::new(),
            neutral_slots: [None, None],
            difficulty: AiDifficulty::Medium,
            team_delays: DEFAULT_TEAM_DELAYS,
            total_cap: DEFAULT_TOTAL_AI_TEAM_CAP,
            min_defense: DEFAULT_MIN_DEFENSE,
            max_defense: DEFAULT_MAX_DEFENSE,
            use_min_defense: true,
            success_delta: DEFAULT_SUCCESS_DELTA,
            failure_delta: DEFAULT_FAILURE_DELTA,
            track_coeff: DEFAULT_TRACK_COEFF,
            eligible: Vec::new(),
            picks: Vec::new(),
            forced_defense_full: HashSet::new(),
            rng: 0xC1A1_u32,
        };
        ai.load_teams(sections);
        if let Some(rules) = rule_sections {
            ai.load_triggers(rules, sections, type_index, type_names);
            ai.configure_general(rules);
        }
        ai.load_triggers(sections, sections, type_index, type_names);
        ai
    }

    /// Apply `[General]` AI scalars from rules sections (TeamDelays, caps, weight deltas).
    pub(crate) fn configure_general(&mut self, sections: &Sections) {
        let index = SectionIndex::new(sections);
        let Some(entries) = index.get("General") else {
            return;
        };
        if let Some(v) = read_number_array(entries, "TeamDelays") {
            for (i, n) in v.into_iter().take(3).enumerate() {
                self.team_delays[i] = n.max(1);
            }
        }
        if let Some(v) = read_number_array(entries, "TotalAITeamCap") {
            for (i, n) in v.into_iter().take(3).enumerate() {
                self.total_cap[i] = n;
            }
        }
        if let Some(v) = read_number_array(entries, "MinimumAIDefensiveTeams") {
            for (i, n) in v.into_iter().take(3).enumerate() {
                self.min_defense[i] = n;
            }
        }
        if let Some(v) = read_number_array(entries, "MaximumAIDefensiveTeams") {
            for (i, n) in v.into_iter().take(3).enumerate() {
                self.max_defense[i] = n;
            }
        }
        if let Some(raw) = entry(entries, "UseMinDefenseRule") {
            self.use_min_defense = parse_bool_flag(raw);
        }
        if let Some(n) = entry(entries, "AITriggerSuccessWeightDelta").and_then(parse_i32) {
            self.success_delta = n;
        }
        if let Some(n) = entry(entries, "AITriggerFailureWeightDelta").and_then(parse_i32) {
            self.failure_delta = n;
        }
        if let Some(n) = entry(entries, "AITriggerTrackRecordCoefficient").and_then(parse_i32) {
            self.track_coeff = n;
        }
    }

    pub(crate) fn set_difficulty(&mut self, diff: AiDifficulty) {
        self.difficulty = diff;
    }

    /// Current difficulty row's TotalAITeamCap (campaign complement already applied).
    pub(crate) fn total_team_cap(&self) -> u32 {
        self.total_cap[self.difficulty.ai_row()]
    }

    /// House + IsBaseDefense for a catalog TeamType (includes pure-script / no-TaskForce).
    pub(crate) fn team_house_defense(&self, team_key: &str) -> Option<(&str, bool)> {
        self.teams
            .get(team_key)
            .map(|m| (m.house.as_str(), m.base_defense))
            .or_else(|| {
                let key = normalize(team_key);
                self.teams
                    .get(&key)
                    .map(|m| (m.house.as_str(), m.base_defense))
            })
    }

    /// Clear per-pick defense-full overrides before recruiter eviction / observe.
    pub(crate) fn clear_forced_defense_full(&mut self) {
        self.forced_defense_full.clear();
    }

    /// After a successful TotalAITeamCap defense eviction for `house`.
    pub(crate) fn force_defense_full(&mut self, house: &str) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if self.forced_defense_full.len() < MAX_HOUSES || self.forced_defense_full.contains(&key)
        {
            self.forced_defense_full.insert(key);
        }
    }

    /// Decrement reserved instance count after an eviction (active / pending).
    pub(crate) fn sub_team_reserved(&mut self, team_key: &str, count: u32) {
        if count == 0 || team_key.is_empty() {
            return;
        }
        if let Some(slot) = self.team_reserved.get_mut(team_key) {
            *slot = slot.saturating_sub(count);
            return;
        }
        let key = normalize(team_key);
        if let Some(slot) = self.team_reserved.get_mut(&key) {
            *slot = slot.saturating_sub(count);
        }
    }

    /// Toggle General.UseMinDefenseRule (tests / rules overlay).
    pub(crate) fn set_use_min_defense(&mut self, on: bool) {
        self.use_min_defense = on;
    }

    pub(crate) fn set_seed(&mut self, seed: u32) {
        self.rng = if seed == 0 { 0xC1A1 } else { seed };
    }

    pub(crate) fn set_ai_triggers(&mut self, house: &str, enabled: bool) {
        let key = normalize(house);
        if key.is_empty() || is_none(house) {
            return;
        }
        if self.ai_on.len() < MAX_HOUSES || self.ai_on.contains_key(&key) {
            self.ai_on.insert(key, enabled);
        }
    }

    pub(crate) fn set_ai_ratio(&mut self, house: &str, ratio: i32) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if self.ratio.len() < MAX_HOUSES || self.ratio.contains_key(&key) {
            self.ratio.insert(key, ratio);
        }
    }

    pub(crate) fn set_preferred_target(&mut self, house: &str, target_type: i32) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if self.preferred_target.len() < MAX_HOUSES || self.preferred_target.contains_key(&key) {
            self.preferred_target.insert(key, target_type);
        }
    }

    pub(crate) fn preferred_target(&self, house: &str) -> i32 {
        self.preferred_target
            .get(&normalize(house))
            .copied()
            .unwrap_or(1)
    }

    pub(crate) fn set_preferred_cell(&mut self, house: &str, cell: Option<u32>) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        match cell {
            Some(c) => {
                if self.preferred_cell.len() < MAX_HOUSES || self.preferred_cell.contains_key(&key) {
                    self.preferred_cell.insert(key, c);
                }
            }
            None => {
                self.preferred_cell.remove(&key);
            }
        }
    }

    pub(crate) fn preferred_cell(&self, house: &str) -> Option<u32> {
        self.preferred_cell.get(&normalize(house)).copied()
    }

    pub(crate) fn make_ally(&mut self, a: &str, b: &str) {
        let a = normalize(a);
        let b = normalize(b);
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        // MakeAlly clears only caller's anger toward the other house.
        if self.anger.get(&a).is_some_and(|e| e == &b) {
            self.anger.remove(&a);
        }
        let pair = ally_pair(&a, &b);
        if self.alliances.len() < MAX_HOUSES * 2 {
            self.alliances.insert(pair);
        }
    }

    pub(crate) fn make_enemy(&mut self, a: &str, b: &str) {
        let a = normalize(a);
        let b = normalize(b);
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        self.alliances.remove(&ally_pair(&a, &b));
        if self.anger.len() < MAX_HOUSES || self.anger.contains_key(&a) {
            self.anger.insert(a, b);
        }
    }

    pub(crate) fn allied(&self, a: &str, b: &str) -> bool {
        self.alliances.contains(&ally_pair(a, b))
    }

    pub(crate) fn anger_of(&self, house: &str) -> Option<&str> {
        self.anger.get(&normalize(house)).map(String::as_str)
    }

    pub(crate) fn set_production(&mut self, house: &str, on: bool) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if on {
            if self.production.len() < MAX_HOUSES {
                self.production.insert(key);
            }
        } else {
            self.production.remove(&key);
        }
    }

    pub(crate) fn set_autocreate(&mut self, house: &str, on: bool) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if on {
            if self.autocreate.len() < MAX_HOUSES {
                self.autocreate.insert(key);
            }
        } else {
            self.autocreate.remove(&key);
        }
    }

    pub(crate) fn production_active(&self, house: &str) -> bool {
        self.production.contains(&normalize(house))
    }

    pub(crate) fn autocreate_active(&self, house: &str) -> bool {
        self.autocreate.contains(&normalize(house))
    }

    /// Refresh house economy / power / team counts for condition evaluation.
    /// When `house` is already the stored normalized key, updates in place (no alloc).
    pub(crate) fn observe_house(&mut self, house: &str, obs: HouseObs) {
        if let Some(slot) = self.obs.get_mut(house) {
            *slot = obs;
            return;
        }
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if key != house {
            if let Some(slot) = self.obs.get_mut(&key) {
                *slot = obs;
                return;
            }
        }
        if self.obs.len() < MAX_HOUSES || self.obs.contains_key(&key) {
            self.obs.insert(key, obs);
        }
    }

    /// Copy current observation (or default) so callers can fold team counts.
    /// Prefers an exact key hit so hot-path house_order names avoid re-normalize.
    pub(crate) fn obs_snapshot(&self, house: &str) -> HouseObs {
        if let Some(o) = self.obs.get(house) {
            return *o;
        }
        self.obs
            .get(&normalize(house))
            .copied()
            .unwrap_or_default()
    }

    /// Clear then rebuild type ownership counts (house_slot, type_idx) → living count.
    pub(crate) fn clear_type_counts(&mut self) {
        self.type_counts.clear();
    }

    /// Zero reserved counts in place (keeps interned keys; no per-tick string rebuild).
    pub(crate) fn clear_team_reserved(&mut self) {
        for count in self.team_reserved.values_mut() {
            *count = 0;
        }
    }

    /// Record living units for one `(house_pop_slot, type_idx)` — numeric keys only.
    pub(crate) fn note_type_count(&mut self, house_slot: u32, type_idx: u32, count: u32) {
        let key = (house_slot, type_idx);
        if count == 0 {
            self.type_counts.remove(&key);
        } else if self.type_counts.len() < MAX_TRIGGERS * 4 || self.type_counts.contains_key(&key) {
            self.type_counts.insert(key, count);
        }
    }

    /// Add reserved instances for one TeamType (active / pending / waiting).
    /// `team_key` must already be the recruiter catalog key (normalized).
    /// Hot path: mutate existing slots without allocating; new keys only when under cap.
    pub(crate) fn add_team_reserved(&mut self, team_key: &str, count: u32) {
        if count == 0 || team_key.is_empty() {
            return;
        }
        if let Some(slot) = self.team_reserved.get_mut(team_key) {
            *slot = slot.saturating_add(count);
            return;
        }
        let key = normalize(team_key);
        if let Some(slot) = self.team_reserved.get_mut(&key) {
            *slot = slot.saturating_add(count);
            return;
        }
        // Cap admits in walk order (active → pending → waiting); never hash-truncate.
        if self.team_reserved.len() >= MAX_TEAM_NAMES {
            return;
        }
        self.team_reserved.insert(key, count);
    }

    /// Adjust weights after a TeamType finishes (`succeeded`) or fails/cancels.
    pub(crate) fn record_team_outcome(&mut self, team_id: &str, succeeded: bool) {
        let key = normalize(team_id);
        // Index walk avoids holding `&self.triggers` across `&mut self` weight updates.
        let n = self.triggers.len();
        for i in 0..n {
            if self.triggers[i].primary_team != key {
                continue;
            }
            let id = self.triggers[i].id.clone();
            let min = self.triggers[i].weight_min;
            let max = self.triggers[i].weight_max;
            let current = self.triggers[i].weight_current;
            self.update_weight(&id, min, max, current, succeeded);
        }
    }

    /// Run due houses; returns CreateTeam picks (also stored in `self.picks`).
    ///
    /// `house_order` / `house_slots` are parallel: already-normalized names and their
    /// population slots. Slots drive ownership counts; names keep control-surface maps.
    pub(crate) fn pick(
        &mut self,
        tick: u32,
        house_order: &[String],
        house_slots: &[usize],
    ) -> &[TeamPick] {
        self.picks.clear();
        // Resolve neutral slots by index walk — no per-tick name→slot HashMap rebuild.
        self.neutral_slots = [None, None];
        for (name, &slot) in house_order.iter().zip(house_slots.iter()) {
            if name == "NEUTRAL" {
                self.neutral_slots[0] = Some(slot as u32);
            } else if name == "CIVILIAN" {
                self.neutral_slots[1] = Some(slot as u32);
            }
        }
        let row = self.difficulty.ai_row();
        let delay = self.team_delays[row].max(1);
        let total_cap = self.total_cap[row];
        let min_def = self.min_defense[row];
        let max_def = self.max_defense[row];

        for (index, house_key) in house_order.iter().enumerate() {
            if house_key.is_empty() {
                continue;
            }
            if !self.ai_on.get(house_key).copied().unwrap_or(false) {
                continue;
            }
            let due = self.next_tick.get(house_key).copied().unwrap_or(0);
            if tick < due {
                continue;
            }
            self.next_tick
                .insert(house_key.clone(), tick.saturating_add(delay));

            let ratio = self.ratio.get(house_key).copied().unwrap_or(100);
            let roll = self.rand_inclusive(1, 100);
            if roll > ratio.max(0) as u32 {
                continue;
            }

            let obs = self.obs.get(house_key).copied().unwrap_or_default();
            let mut team_total = obs.team_total;
            let mut team_defense = obs.team_defense;
            // Recruiter may have already freed one defense slot and stamped force_defense_full.
            let defense_full = team_defense > max_def
                || self.forced_defense_full.contains(house_key);
            if team_total >= total_cap {
                continue;
            }

            let house_slot = house_slots.get(index).copied().map(|s| s as u32);
            let enemy = self.resolve_enemy(house_key, house_order);
            let enemy_slot = enemy.as_ref().and_then(|e| {
                house_order
                    .iter()
                    .zip(house_slots.iter())
                    .find(|(n, _)| *n == e)
                    .map(|(_, &s)| s as u32)
            });
            let needs_defense = enemy.is_none()
                || (self.use_min_defense && team_defense < min_def);

            self.eligible.clear();
            for (ti, trigger) in self.triggers.iter().enumerate() {
                if !trigger.enabled {
                    continue;
                }
                if !self.diff_allows(trigger.difficulties) {
                    continue;
                }
                if trigger.skirmish {
                    // Campaign path skips skirmish-only rows.
                    continue;
                }
                if !self.owner_matches(&trigger.owner, house_key) {
                    continue;
                }
                if !self.side_matches(trigger.side_index, obs.country_side) {
                    continue;
                }
                let primary = self.teams.get(&trigger.primary_team);
                let secondary = trigger
                    .secondary_team
                    .as_ref()
                    .and_then(|id| self.teams.get(id));
                let base_defense = trigger.base_defense
                    || primary.is_some_and(|t| t.base_defense)
                    || secondary.is_some_and(|t| t.base_defense);
                if base_defense {
                    if defense_full {
                        continue;
                    }
                } else if needs_defense {
                    continue;
                }
                if !self.condition_met(trigger, house_key, house_slot, enemy.as_deref(), enemy_slot)
                {
                    continue;
                }
                if !self.team_available(trigger, house_key) {
                    continue;
                }
                self.eligible.push(ti);
            }

            if let Some(sel) = self.select_weighted() {
                let trigger = &self.triggers[sel];
                let teams = [
                    Some(trigger.primary_team.clone()),
                    trigger.secondary_team.clone(),
                ];
                for team_id in teams.into_iter().flatten() {
                    if let Some(meta) = self.teams.get(&team_id) {
                        if meta.max >= 0 {
                            // Cap checked in team_available; still skip if over.
                        }
                        let _ = meta;
                    }
                    if team_total >= total_cap {
                        break;
                    }
                    self.picks.push(TeamPick {
                        trigger_id: trigger.id.clone(),
                        team_id: team_id.clone(),
                        house: house_key.clone(),
                    });
                    team_total = team_total.saturating_add(1);
                    if self.teams.get(&team_id).is_some_and(|t| t.base_defense)
                        || trigger.base_defense
                    {
                        team_defense = team_defense.saturating_add(1);
                    }
                }
            }
        }
        &self.picks
    }

    fn load_teams(&mut self, sections: &Sections) {
        let index = SectionIndex::new(sections);
        let Some(list) = index.get("TeamTypes") else {
            return;
        };
        for (_, id) in list {
            let id = id.trim();
            if id.is_empty() || is_none(id) {
                continue;
            }
            let key = normalize(id);
            if self.teams.contains_key(&key) || self.teams.len() >= MAX_TEAM_NAMES {
                continue;
            }
            let Some(entries) = index.get(id) else {
                continue;
            };
            let house = entry(entries, "House")
                .map(str::trim)
                .filter(|s| !s.is_empty() && !is_none(s))
                .map(normalize)
                .unwrap_or_default();
            let max = entry(entries, "Max").and_then(parse_i32).unwrap_or(-1);
            let base_defense = entry(entries, "IsBaseDefense")
                .map(parse_bool_flag)
                .unwrap_or(false);
            self.teams.insert(
                key,
                TeamMeta {
                    house,
                    max,
                    base_defense,
                },
            );
        }
    }

    fn load_triggers(
        &mut self,
        source: &Sections,
        enable_source: &Sections,
        type_index: &mut HashMap<String, u32>,
        type_names: &mut Vec<String>,
    ) {
        let index = SectionIndex::new(source);
        let enable_index = SectionIndex::new(enable_source);
        let Some(list) = index.get("AITriggerTypes") else {
            return;
        };
        let ignore_global = enable_index
            .get("Basic")
            .and_then(|e| entry(e, "IgnoreGlobalAITriggers"))
            .map(parse_bool_flag)
            .unwrap_or(false);

        for (id, value) in list {
            let id = id.trim();
            if id.is_empty() || is_none(id) {
                continue;
            }
            // Directory rows are `id = csv`; numbered lists use value as id — accept both.
            let (trig_id, csv) = if value.contains(',') {
                (id, value.as_str())
            } else {
                continue;
            };
            if self.triggers.len() >= MAX_TRIGGERS {
                break;
            }
            let key = normalize(trig_id);
            if self.by_id.contains_key(&key) {
                continue;
            }
            let enabled = enable_index
                .get("AITriggerTypesEnable")
                .and_then(|e| entry(e, trig_id))
                .map(parse_bool_flag)
                .unwrap_or(false);
            // IgnoreGlobalAITriggers: only keep rows that this map explicitly enables.
            if ignore_global && !enabled {
                continue;
            }
            let Some(def) = parse_trigger(&key, csv, enabled, type_index, type_names) else {
                continue;
            };
            let idx = self.triggers.len();
            self.by_id.insert(key, idx);
            self.weights.insert(
                def.id.clone(),
                WeightRecord {
                    weight: def.weight_current,
                    attempts: 0,
                    successes: 0,
                },
            );
            self.triggers.push(def);
        }
    }

    fn diff_allows(&self, flags: DiffFlags) -> bool {
        match self.difficulty {
            AiDifficulty::Easy => flags.easy,
            AiDifficulty::Medium => flags.medium,
            AiDifficulty::Hard => flags.hard,
        }
    }

    fn owner_matches(&self, trigger_owner: &str, house: &str) -> bool {
        if trigger_owner == "<ALL>" {
            return true;
        }
        trigger_owner == house
    }

    fn side_matches(&self, side_index: i32, country_side: u8) -> bool {
        if side_index < 1 || side_index > 3 {
            return true;
        }
        country_side as i32 == side_index - 1
    }

    fn resolve_enemy(&self, house: &str, house_order: &[String]) -> Option<String> {
        if let Some(anger) = self.anger.get(house) {
            return Some(anger.clone());
        }
        for other in house_order {
            let o = normalize(other);
            if o.is_empty() || o == house {
                continue;
            }
            if self.allied(house, &o) {
                continue;
            }
            return Some(o);
        }
        None
    }

    fn condition_met(
        &self,
        trigger: &TriggerDef,
        house: &str,
        house_slot: Option<u32>,
        enemy: Option<&str>,
        enemy_slot: Option<u32>,
    ) -> bool {
        match trigger.condition.kind {
            ConditionKind::None => true,
            ConditionKind::HouseOwns => {
                let count = self.count_owned(house_slot, trigger.condition.object);
                self.compare(count, &trigger.condition)
            }
            ConditionKind::EnemyOwns => {
                if enemy.is_none() {
                    return false;
                }
                let count = self.count_owned(enemy_slot, trigger.condition.object);
                self.compare(count, &trigger.condition)
            }
            ConditionKind::NeutralOwns => {
                // Civilian / neutral house keys when present in the pop index.
                let count = self.count_owned(self.neutral_slots[0], trigger.condition.object)
                    + self.count_owned(self.neutral_slots[1], trigger.condition.object);
                self.compare(count, &trigger.condition)
            }
            ConditionKind::EnemyCashExceeds => {
                let Some(enemy) = enemy else {
                    return false;
                };
                let credits = self.obs.get(enemy).map(|o| o.credits).unwrap_or(0);
                self.compare(credits, &trigger.condition)
            }
            ConditionKind::EnemyPowerYellow => {
                let Some(enemy) = enemy else {
                    return false;
                };
                self.obs
                    .get(enemy)
                    .is_some_and(|o| o.power_surplus < 100)
            }
            ConditionKind::EnemyPowerRed => {
                let Some(enemy) = enemy else {
                    return false;
                };
                self.obs
                    .get(enemy)
                    .is_some_and(|o| o.power_surplus < 0)
            }
            ConditionKind::IronNearly => self.obs.get(house).is_some_and(|o| o.iron_nearly),
            ConditionKind::ChronoNearly => self.obs.get(house).is_some_and(|o| o.chrono_nearly),
        }
    }

    fn compare(&self, value: i32, condition: &Condition) -> bool {
        let Some((cmp, operand)) = condition.cmp else {
            return false;
        };
        cmp.test(value, operand)
    }

    fn count_owned(&self, house_slot: Option<u32>, object: Option<u32>) -> i32 {
        let (Some(slot), Some(type_idx)) = (house_slot, object) else {
            return 0;
        };
        self.type_counts
            .get(&(slot, type_idx))
            .copied()
            .unwrap_or(0) as i32
    }

    fn team_available(&self, trigger: &TriggerDef, house: &str) -> bool {
        let check = |team_id: &str| -> bool {
            let Some(meta) = self.teams.get(team_id) else {
                return false;
            };
            if !meta.house.is_empty() && meta.house != house {
                return false;
            }
            // TeamType.Max is per-type reserved (active+pending+waiting), not house total.
            if meta.max >= 0 {
                let reserved = self.team_reserved.get(team_id).copied().unwrap_or(0);
                if reserved >= meta.max as u32 {
                    return false;
                }
            }
            true
        };
        if !check(&trigger.primary_team) {
            return false;
        }
        if let Some(sec) = &trigger.secondary_team {
            if !check(sec) {
                return false;
            }
        }
        true
    }

    fn select_weighted(&mut self) -> Option<usize> {
        if self.eligible.is_empty() {
            return None;
        }
        let mut priority = false;
        let mut total: i64 = 0;
        for &ti in &self.eligible {
            let id = &self.triggers[ti].id;
            let w = self
                .weights
                .get(id)
                .map(|r| r.weight)
                .unwrap_or(self.triggers[ti].weight_current);
            if w == WEIGHT_PRIORITY {
                priority = true;
            }
            if w > 0 {
                total = total.saturating_add(i64::from(w));
            }
        }
        if total <= 0 && !priority {
            return None;
        }
        let use_priority = priority;
        let mut band_total: i64 = 0;
        for &ti in &self.eligible {
            let id = &self.triggers[ti].id;
            let w = self
                .weights
                .get(id)
                .map(|r| r.weight)
                .unwrap_or(self.triggers[ti].weight_current);
            if use_priority {
                if w == WEIGHT_PRIORITY {
                    band_total = band_total.saturating_add(i64::from(w));
                }
            } else if w > 0 {
                band_total = band_total.saturating_add(i64::from(w));
            }
        }
        if band_total <= 0 {
            return None;
        }
        let mut roll = if band_total == 1 {
            1
        } else {
            i64::from(self.rand_inclusive(1, band_total as u32))
        };
        for &ti in &self.eligible {
            let id = &self.triggers[ti].id;
            let w = self
                .weights
                .get(id)
                .map(|r| r.weight)
                .unwrap_or(self.triggers[ti].weight_current);
            let take = if use_priority {
                w == WEIGHT_PRIORITY
            } else {
                w > 0
            };
            if !take {
                continue;
            }
            roll -= i64::from(w);
            if roll <= 0 {
                return Some(ti);
            }
        }
        self.eligible.last().copied()
    }

    fn update_weight(
        &mut self,
        id: &str,
        min: i32,
        max: i32,
        initial: i32,
        succeeded: bool,
    ) {
        let record = self.weights.entry(id.to_string()).or_insert(WeightRecord {
            weight: initial,
            attempts: 0,
            successes: 0,
        });
        let track = record.successes as i32 - (record.attempts as i32) / 2;
        let delta = if succeeded {
            self.success_delta.saturating_add(track.max(0))
        } else {
            self.failure_delta
                .saturating_add((track * self.track_coeff).min(0))
        };
        let next = record.weight.saturating_add(delta);
        record.weight = next.clamp(min, max);
        record.attempts = record.attempts.saturating_add(1);
        if succeeded {
            record.successes = record.successes.saturating_add(1);
        }
    }

    /// Inclusive range `1..=upper` (or `0` when upper is 0).
    fn rand_inclusive(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = if x == 0 { 0xC1A1 } else { x };
        let span = hi.saturating_sub(lo).saturating_add(1);
        lo.saturating_add(x % span)
    }
}

fn parse_trigger(
    id: &str,
    csv: &str,
    enabled: bool,
    type_index: &mut HashMap<String, u32>,
    type_names: &mut Vec<String>,
) -> Option<TriggerDef> {
    let fields: Vec<&str> = csv.split(',').map(str::trim).collect();
    if fields.len() != 18 {
        return None;
    }
    let primary = normalize(fields[1]);
    if primary.is_empty() || is_none(fields[1]) {
        return None;
    }
    let owner = {
        let o = fields[2].trim();
        if o.is_empty() || is_none(o) {
            "<ALL>".to_string()
        } else if o.eq_ignore_ascii_case("<all>") {
            "<ALL>".to_string()
        } else {
            normalize(o)
        }
    };
    let cond_type = parse_i32(fields[4])?;
    let kind = ConditionKind::from_i32(cond_type)?;
    let object_raw = fields[5].trim();
    let object = if object_raw.is_empty() || is_none(object_raw) {
        None
    } else {
        intern_type_name(object_raw, type_index, type_names)
    };
    let hex = fields[6].trim();
    if hex.len() != CONDITION_HEX_LEN || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let cmp = match kind {
        ConditionKind::EnemyOwns
        | ConditionKind::HouseOwns
        | ConditionKind::NeutralOwns
        | ConditionKind::EnemyCashExceeds => {
            let operand = read_i32_le_hex(hex, 0)?;
            let cmp_ty = read_i32_le_hex(hex, 4)?;
            let cmp = Comparator::from_i32(cmp_ty)?;
            Some((cmp, operand))
        }
        _ => None,
    };
    let weight_current = parse_i32(fields[7])?;
    let weight_min = parse_i32(fields[8])?;
    let weight_max = parse_i32(fields[9])?;
    let skirmish = parse_i32(fields[10]).unwrap_or(0) != 0;
    let side_index = parse_i32(fields[12]).unwrap_or(0);
    let base_defense = parse_i32(fields[13]).unwrap_or(0) != 0;
    let secondary = {
        let s = fields[14].trim();
        if s.is_empty() || is_none(s) {
            None
        } else {
            Some(normalize(s))
        }
    };
    let difficulties = DiffFlags {
        easy: parse_i32(fields[15]).unwrap_or(0) != 0,
        medium: parse_i32(fields[16]).unwrap_or(0) != 0,
        hard: parse_i32(fields[17]).unwrap_or(0) != 0,
    };
    Some(TriggerDef {
        id: normalize(id),
        primary_team: primary,
        secondary_team: secondary,
        owner,
        condition: Condition { kind, object, cmp },
        weight_current,
        weight_min,
        weight_max,
        side_index,
        base_defense,
        skirmish,
        difficulties,
        enabled,
    })
}

fn read_i32_le_hex(hex: &str, byte_offset: usize) -> Option<i32> {
    let start = byte_offset * 2;
    let end = start + 8;
    if end > hex.len() {
        return None;
    }
    let mut bytes = [0u8; 4];
    for i in 0..4 {
        let s = start + i * 2;
        bytes[i] = u8::from_str_radix(&hex[s..s + 2], 16).ok()?;
    }
    Some(i32::from_le_bytes(bytes))
}

fn read_number_array(entries: &[(String, String)], key: &str) -> Option<Vec<u32>> {
    let raw = entry(entries, key)?;
    let mut out = Vec::new();
    for part in raw.split(',') {
        let n = parse_i32(part.trim())?;
        if n < 0 {
            return None;
        }
        out.push(n as u32);
    }
    if out.is_empty() { None } else { Some(out) }
}

fn ally_pair(a: &str, b: &str) -> (String, String) {
    let a = normalize(a);
    let b = normalize(b);
    if a <= b { (a, b) } else { (b, a) }
}

fn intern_type_name(
    name: &str,
    type_index: &mut HashMap<String, u32>,
    type_names: &mut Vec<String>,
) -> Option<u32> {
    let key = normalize(name);
    if key.is_empty() {
        return None;
    }
    if let Some(&idx) = type_index.get(&key) {
        return Some(idx);
    }
    if type_index.len() >= MAX_TEAM_NAMES {
        return None;
    }
    let idx = type_index.len() as u32;
    type_names.push(key.clone());
    type_index.insert(key, idx);
    Some(idx)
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

fn parse_bool_flag(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    matches!(t.as_bytes()[0].to_ascii_uppercase(), b'1' | b'T' | b'Y')
}

fn parse_i32(s: &str) -> Option<i32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i32>().ok()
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

    /// 32 zero bytes as hex (comparator Less/0 against operand 0).
    fn cond_hex_ge_one() -> String {
        // operand = 1, comparator = GreaterOrEqual (3)
        let mut bytes = [0u8; 32];
        bytes[0] = 1;
        bytes[4] = 3;
        bytes.iter().map(|b| format!("{b:02X}")).collect()
    }

    fn trigger_csv(team: &str, owner: &str, cond: i32, object: &str) -> String {
        let hex = cond_hex_ge_one();
        format!(
            "name,{team},{owner},0,{cond},{object},{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        )
    }

    fn fresh_ai(map: &Sections) -> (HouseAi, HashMap<String, u32>, Vec<String>) {
        let mut type_index = HashMap::new();
        let mut type_names = Vec::new();
        let ai = HouseAi::new(map, None, &mut type_index, &mut type_names);
        (ai, type_index, type_names)
    }

    #[test]
    fn parses_enable_and_picks_when_house_owns() {
        let hex = cond_hex_ge_one();
        let csv = format!(
            "n,atkTeam,SOVIETS,0,1,E1,{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "atkTeam")]),
            (
                "atkTeam",
                &[
                    ("House", "Soviets"),
                    ("TaskForce", "tf"),
                    ("Max", "3"),
                    ("IsBaseDefense", "no"),
                ],
            ),
            ("AITriggerTypes", &[("trig1", csv.as_str())]),
            ("AITriggerTypesEnable", &[("trig1", "yes")]),
        ]);
        let (mut ai, type_index, _) = fresh_ai(&map);
        ai.set_difficulty(AiDifficulty::Medium);
        ai.set_use_min_defense(false);
        ai.set_ai_triggers("Soviets", true);
        let e1 = *type_index.get("E1").expect("E1 interned from trigger");
        ai.note_type_count(0, e1, 2);
        ai.observe_house(
            "Soviets",
            HouseObs {
                credits: 1000,
                power_surplus: 200,
                team_total: 0,
                team_defense: 0,
                country_side: 1,
                ..HouseObs::default()
            },
        );
        // Enemy present so non-defense triggers are eligible.
        ai.observe_house("GREECE", HouseObs::default());
        let houses = vec!["SOVIETS".into(), "GREECE".into()];
        let slots = vec![0usize, 1];
        let picks = ai.pick(0, &houses, &slots);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0].team_id, "ATKTEAM");
        assert_eq!(picks[0].house, "SOVIETS");
        let _ = trigger_csv;
    }

    #[test]
    fn make_ally_clears_anger_and_blocks_enemy_resolution() {
        let (mut ai, _, _) = fresh_ai(&sections(&[]));
        ai.make_enemy("Soviets", "Greece");
        assert_eq!(ai.anger_of("Soviets"), Some("GREECE"));
        ai.make_ally("Soviets", "Greece");
        assert!(ai.anger_of("Soviets").is_none());
        assert!(ai.allied("Soviets", "Greece"));
        let houses = ["SOVIETS".into(), "GREECE".into()];
        assert!(ai.resolve_enemy("SOVIETS", &houses).is_none());
    }

    #[test]
    fn weight_priority_beats_lower_weights() {
        let hex = cond_hex_ge_one();
        let low = format!(
            "n,lowTeam,SOVIETS,0,-1,<none>,{hex},10,0,100,0,0,0,0,<none>,1,1,1"
        );
        let high = format!(
            "n,hiTeam,SOVIETS,0,-1,<none>,{hex},5000,0,5000,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "lowTeam"), ("1", "hiTeam")]),
            ("lowTeam", &[("House", "Soviets"), ("Max", "-1")]),
            ("hiTeam", &[("House", "Soviets"), ("Max", "-1")]),
            ("AITriggerTypes", &[("a", low.as_str()), ("b", high.as_str())]),
            ("AITriggerTypesEnable", &[("a", "yes"), ("b", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        ai.set_use_min_defense(false);
        ai.set_ai_triggers("Soviets", true);
        ai.observe_house("GREECE", HouseObs::default());
        ai.observe_house("SOVIETS", HouseObs::default());
        let houses = vec!["SOVIETS".into(), "GREECE".into()];
        let slots = vec![0usize, 1];
        let picks = ai.pick(0, &houses, &slots);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0].team_id, "HITEAM");
    }

    #[test]
    fn team_max_uses_reserved_not_house_total() {
        let hex = cond_hex_ge_one();
        let csv = format!(
            "n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "atkTeam")]),
            (
                "atkTeam",
                &[("House", "Soviets"), ("Max", "1"), ("IsBaseDefense", "no")],
            ),
            ("AITriggerTypes", &[("trig1", csv.as_str())]),
            ("AITriggerTypesEnable", &[("trig1", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        ai.set_use_min_defense(false);
        ai.set_ai_triggers("Soviets", true);
        ai.observe_house("GREECE", HouseObs::default());
        ai.observe_house(
            "SOVIETS",
            HouseObs {
                team_total: 0,
                ..HouseObs::default()
            },
        );
        let houses = vec!["SOVIETS".into(), "GREECE".into()];
        let slots = vec![0usize, 1];
        assert_eq!(ai.pick(0, &houses, &slots).len(), 1);
        ai.next_tick.insert("SOVIETS".into(), 0);
        ai.clear_team_reserved();
        ai.add_team_reserved("ATKTEAM", 1);
        assert!(
            ai.pick(1, &houses, &slots).is_empty(),
            "Max=1 blocks when this TeamType is already reserved"
        );
    }

    #[test]
    fn success_and_failure_adjust_weights_with_attempts() {
        let hex = cond_hex_ge_one();
        let csv = format!(
            "n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "atkTeam")]),
            ("atkTeam", &[("House", "Soviets")]),
            ("AITriggerTypes", &[("trig1", csv.as_str())]),
            ("AITriggerTypesEnable", &[("trig1", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        ai.record_team_outcome("atkTeam", true);
        let w = ai.weights.get("TRIG1").copied().expect("weight row");
        assert_eq!(w.attempts, 1);
        assert_eq!(w.successes, 1);
        assert!(w.weight > 50, "success should raise weight from 50");
        ai.record_team_outcome("atkTeam", false);
        let w2 = ai.weights.get("TRIG1").copied().expect("weight row");
        assert_eq!(w2.attempts, 2);
        assert_eq!(w2.successes, 1);
        assert!(w2.weight < w.weight, "failure should lower weight");
    }

    #[test]
    fn forced_defense_full_blocks_defense_after_cap_eviction() {
        let hex = cond_hex_ge_one();
        let def = format!(
            "n,defTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,1,0,<none>,1,1,1"
        );
        let atk = format!(
            "n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "defTeam"), ("1", "atkTeam")]),
            (
                "defTeam",
                &[("House", "Soviets"), ("Max", "-1"), ("IsBaseDefense", "yes")],
            ),
            (
                "atkTeam",
                &[("House", "Soviets"), ("Max", "-1"), ("IsBaseDefense", "no")],
            ),
            ("AITriggerTypes", &[("d", def.as_str()), ("a", atk.as_str())]),
            ("AITriggerTypesEnable", &[("d", "yes"), ("a", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        ai.set_use_min_defense(false);
        ai.set_ai_triggers("Soviets", true);
        ai.force_defense_full("Soviets");
        ai.observe_house("GREECE", HouseObs::default());
        ai.observe_house(
            "SOVIETS",
            HouseObs {
                team_total: 0,
                team_defense: 0,
                ..HouseObs::default()
            },
        );
        let houses = vec!["SOVIETS".into(), "GREECE".into()];
        let slots = vec![0usize, 1];
        let picks = ai.pick(0, &houses, &slots);
        assert_eq!(picks.len(), 1, "freed slot should admit a non-defense team");
        assert_eq!(picks[0].team_id, "ATKTEAM");
    }

    #[test]
    fn switches_off_until_ai_triggers_begin() {
        let hex = cond_hex_ge_one();
        let csv = format!(
            "n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1"
        );
        let map = sections(&[
            ("TeamTypes", &[("0", "atkTeam")]),
            ("atkTeam", &[("House", "Soviets")]),
            ("AITriggerTypes", &[("trig1", csv.as_str())]),
            ("AITriggerTypesEnable", &[("trig1", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        ai.set_use_min_defense(false);
        ai.observe_house("GREECE", HouseObs::default());
        ai.observe_house("SOVIETS", HouseObs::default());
        let houses = vec!["SOVIETS".into(), "GREECE".into()];
        let slots = vec![0usize, 1];
        assert!(ai.pick(0, &houses, &slots).is_empty());
        ai.set_ai_triggers("Soviets", true);
        assert_eq!(ai.pick(0, &houses, &slots).len(), 1);
        ai.set_ai_triggers("Soviets", false);
        // next_tick still in future from prior pick — force due.
        ai.next_tick.insert("SOVIETS".into(), 0);
        assert!(ai.pick(10_000, &houses, &slots).is_empty());
    }
}
