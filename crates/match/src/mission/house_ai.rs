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
//! | `Recruiter::make_ally` / `make_enemy` | actions 37 / 38 (+ map Allies= seed) |
//! | `Recruiter::set_production` / `set_autocreate` | actions 3 / 13 → plans / Autocreate |
//! | `Recruiter::set_ai_difficulty` | `Mission::with_rules` |
//! | `Recruiter::set_require_both_defense_teams` | Campaign profile binding |
//! | `Recruiter::observe_house` | credits / power / iron·chrono nearly via Mission |
//! | `Recruiter::record_team_outcome` | instance release (Success latch) / pending DestroyTeam |
//! | `HouseAi::pick` + Autocreate | queued inside `Recruiter::run` |

use std::collections::{HashMap, HashSet};

#[path = "house_ai/route.rs"]
mod route;

use super::Sections;
use rera21_sim::battle::Battle;

const CONDITION_HEX_LEN: usize = 64;
/// Weight that forces exclusive selection (baseline priority band).
const WEIGHT_PRIORITY: u32 = 5000;
/// One-time phase between houses when the campaign initializes the team timers.
const HOUSE_PHASE_TICKS: u32 = 175;
/// Default TeamDelays (campaign complement: player easy → AI hard row).
const DEFAULT_TEAM_DELAYS: [u32; 3] = [2000, 2500, 3500];
const DEFAULT_TOTAL_AI_TEAM_CAP: [u32; 3] = [30, 30, 30];
const DEFAULT_MIN_DEFENSE: [u32; 3] = [1, 1, 1];
const DEFAULT_MAX_DEFENSE: [u32; 3] = [2, 2, 2];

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

    /// Campaign computers use the complementary difficulty, indexed hardest first.
    fn ai_row(self) -> usize {
        match self {
            Self::Easy => 0,
            Self::Medium => 1,
            Self::Hard => 2,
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
    record: WeightRecord,
    weight_min: u32,
    weight_max: u32,
    side_index: i32,
    difficulties: DiffFlags,
    global: bool,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct WeightRecord {
    /// Feedback can accumulate fractional points between integer draws.
    weight: f64,
    attempts: u32,
    successes: u32,
}

#[derive(Clone, Debug)]
struct TeamMeta {
    house: String,
    max: i32,
    base_defense: bool,
    route: route::Route,
}

struct HouseSettings {
    country: String,
    side: Option<u8>,
    phase: u32,
    passive: bool,
    admitted_frame: Option<u32>,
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
    pub base: Option<(i32, i32)>,
    pub rival: Option<usize>,
}

/// One weighted CreateTeam pick for the recruiter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TeamPick {
    pub trigger_id: String,
    pub team_id: String,
    pub house: String,
    pub owner: usize,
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
    /// House → anger enemy house key.
    anger: HashMap<String, String>,
    /// Unordered ally pairs.
    alliances: HashSet<(String, String)>,
    production: HashSet<String>,
    autocreate: HashSet<String>,
    houses: HashMap<String, HouseSettings>,
    /// House → next eligible tick.
    next_tick: HashMap<String, u32>,
    /// House → last observation.
    obs: HashMap<String, HouseObs>,
    /// `(house_pop_slot, type_idx)` → living count (filled by `note_type_count`).
    type_counts: HashMap<(u32, u32), u32>,
    /// Reservations by TeamType and owning population slot. A common
    /// template can be active for several different houses.
    team_reserved: HashMap<String, Vec<(usize, u32)>>,
    /// Neutral / civilian pop slots (resolved each pick from house_order / slots).
    neutral_slots: [Option<u32>; 2],
    difficulty: AiDifficulty,
    team_delays: [u32; 3],
    total_cap: [u32; 3],
    min_defense: [u32; 3],
    max_defense: [u32; 3],
    use_min_defense: bool,
    require_both_defense_teams: bool,
    success_delta: f64,
    failure_delta: f64,
    track_coeff: f64,
    /// Scratch: eligible trigger indices.
    eligible: Vec<usize>,
    /// Scratch: picks for this tick.
    picks: Vec<TeamPick>,
    /// Houses that freed a TotalAITeamCap slot by dropping a defense team this pick.
    /// Forces `defense_full` so the freed slot goes to a non-defense pick.
    forced_defense_full: HashSet<String>,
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
            anger: HashMap::new(),
            alliances: HashSet::new(),
            production: HashSet::new(),
            autocreate: HashSet::new(),
            houses: HashMap::new(),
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
            require_both_defense_teams: false,
            success_delta: 1.0,
            failure_delta: -1.0,
            track_coeff: 1.0,
            eligible: Vec::new(),
            picks: Vec::new(),
            forced_defense_full: HashSet::new(),
        };
        let map = SectionIndex::new(sections);
        let rules = rule_sections.map(SectionIndex::new);
        ai.load_teams(&map);
        ai.load_houses(&map, rules.as_ref());
        if let Some(rules) = &rules {
            ai.load_triggers(rules, true, type_index, type_names);
            ai.configure_general(rules);
        }
        ai.configure_general(&map);
        ai.load_triggers(&map, false, type_index, type_names);
        if let Some(switches) = map.get("AITriggerTypesEnable") {
            for (id, value) in switches {
                if let Some(&idx) = ai.by_id.get(&normalize(id)) {
                    ai.triggers[idx].enabled = parse_bool_flag(value);
                }
            }
        }
        if map
            .get("Basic")
            .and_then(|e| entry(e, "IgnoreGlobalAITriggers"))
            .is_some_and(parse_bool_flag)
        {
            for trigger in &mut ai.triggers {
                if trigger.global {
                    trigger.enabled = false;
                }
            }
        }
        ai
    }

    /// Apply `[General]` AI scalars from rules sections (TeamDelays, caps, weight deltas).
    fn configure_general(&mut self, index: &SectionIndex<'_>) {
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
        if let Some(n) = entry(entries, "AITriggerSuccessWeightDelta").and_then(parse_scalar) {
            self.success_delta = n;
        }
        if let Some(n) = entry(entries, "AITriggerFailureWeightDelta").and_then(parse_scalar) {
            self.failure_delta = n;
        }
        if let Some(n) = entry(entries, "AITriggerTrackRecordCoefficient").and_then(parse_scalar) {
            self.track_coeff = n;
        }
    }

    pub(crate) fn set_difficulty(&mut self, diff: AiDifficulty) {
        self.difficulty = diff;
    }

    pub(super) fn set_require_both_defense_teams(&mut self, required: bool) {
        self.require_both_defense_teams = required;
    }

    pub(super) fn is_declared_house(&self, key: &str) -> bool {
        self.houses.contains_key(key)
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
        self.forced_defense_full.insert(key);
    }

    /// Decrement reserved instance count after an eviction (active / pending).
    pub(crate) fn sub_team_reserved(&mut self, team_key: &str, owner: usize) {
        if let Some((_, count)) = self
            .team_reserved
            .get_mut(team_key)
            .and_then(|counts| counts.iter_mut().find(|(slot, _)| *slot == owner))
        {
            *count = count.saturating_sub(1);
        }
    }

    /// Toggle General.UseMinDefenseRule.
    #[cfg(test)]
    pub(crate) fn set_use_min_defense(&mut self, on: bool) {
        self.use_min_defense = on;
    }

    pub(crate) fn set_ai_triggers(&mut self, house: &str, enabled: bool) {
        let key = normalize(house);
        if key.is_empty() || is_none(house) {
            return;
        }
        self.ai_on.insert(key, enabled);
    }

    pub(crate) fn set_ai_ratio(&mut self, house: &str, ratio: i32) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        self.ratio.insert(key, ratio);
    }

    pub(crate) fn set_preferred_target(&mut self, house: &str, target_type: i32) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        self.preferred_target.insert(key, target_type);
    }

    pub(crate) fn preferred_target(&self, house: &str) -> i32 {
        self.preferred_target
            .get(&normalize(house))
            .copied()
            .unwrap_or(1)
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
        self.alliances.insert(pair);
    }

    pub(crate) fn make_enemy(&mut self, a: &str, b: &str) {
        let a = normalize(a);
        let b = normalize(b);
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        self.alliances.remove(&ally_pair(&a, &b));
        self.anger.insert(a, b);
    }

    pub(crate) fn allied(&self, a: &str, b: &str) -> bool {
        self.alliances.contains(&ally_pair(a, b))
    }

    #[cfg(test)]
    fn anger_of(&self, house: &str) -> Option<&str> {
        self.anger.get(&normalize(house)).map(String::as_str)
    }

    pub(crate) fn set_production(&mut self, house: &str, on: bool) {
        let key = normalize(house);
        if key.is_empty() {
            return;
        }
        if on {
            self.production.insert(key);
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
            self.autocreate.insert(key);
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
        if key != house
            && let Some(slot) = self.obs.get_mut(&key)
        {
            *slot = obs;
            return;
        }
        self.obs.insert(key, obs);
    }

    /// Copy current observation (or default) so callers can fold team counts.
    /// Prefers an exact key hit so hot-path house_order names avoid re-normalize.
    pub(crate) fn obs_snapshot(&self, house: &str) -> HouseObs {
        if let Some(o) = self.obs.get(house) {
            return *o;
        }
        self.obs.get(&normalize(house)).copied().unwrap_or_default()
    }

    /// Clear then rebuild type ownership counts (house_slot, type_idx) → living count.
    pub(crate) fn clear_type_counts(&mut self) {
        self.type_counts.clear();
    }

    /// Zero reserved counts in place (keeps interned keys; no per-tick string rebuild).
    pub(crate) fn clear_team_reserved(&mut self) {
        for counts in self.team_reserved.values_mut() {
            counts.clear();
        }
    }

    /// Record living units for one `(house_pop_slot, type_idx)` — numeric keys only.
    pub(crate) fn note_type_count(&mut self, house_slot: u32, type_idx: u32, count: u32) {
        let key = (house_slot, type_idx);
        if count == 0 {
            self.type_counts.remove(&key);
        } else {
            self.type_counts.insert(key, count);
        }
    }

    /// Add reserved instances for one TeamType (active / pending / waiting).
    /// `team_key` must already be the recruiter catalog key (normalized).
    /// Reuse interned keys whenever possible.
    pub(crate) fn add_team_reserved(&mut self, team_key: &str, owner: usize) {
        let counts = match self.team_reserved.get_mut(team_key) {
            Some(counts) => counts,
            None => self.team_reserved.entry(team_key.to_owned()).or_default(),
        };
        if let Some((_, n)) = counts.iter_mut().find(|(slot, _)| *slot == owner) {
            *n = n.saturating_add(1);
        } else {
            counts.push((owner, 1));
        }
    }

    pub(super) fn reserved(&self, team: &str, owner: usize) -> u32 {
        self.team_reserved
            .get(team)
            .and_then(|counts| counts.iter().find(|(slot, _)| *slot == owner))
            .map_or(0, |&(_, n)| n)
    }

    /// Adjust weights after a TeamType finishes (`succeeded`) or fails/cancels.
    pub(crate) fn record_team_outcome(&mut self, team_id: &str, succeeded: bool) {
        let team_id = team_id.trim();
        for trigger in &mut self.triggers {
            if !trigger.primary_team.eq_ignore_ascii_case(team_id) {
                continue;
            }
            let record = &mut trigger.record;
            // Only preceding outcomes contribute. Keep the half point for odd counts.
            let track = f64::from(record.successes) - f64::from(record.attempts) * 0.5;
            let next = if succeeded {
                record.weight + self.success_delta + track.max(0.0)
            } else {
                record.weight + self.failure_delta + (track * self.track_coeff).min(0.0)
            };
            // Apply each bound in order, including when a map reverses them.
            record.weight = next
                .max(f64::from(trigger.weight_min))
                .min(f64::from(trigger.weight_max));
            record.attempts = record.attempts.saturating_add(1);
            record.successes = record.successes.saturating_add(u32::from(succeeded));
        }
    }

    /// Visit each house before its production decisions. An admitted attempt
    /// is consumed once, after the recruiter has refreshed live team counts.
    pub(crate) fn visit_team_clock(&mut self, battle: &mut Battle, frame: u32, house: &str) {
        if self.ratio_allows_team(battle, frame, house)
            && let Some(settings) = self.houses.get_mut(house)
        {
            settings.admitted_frame = Some(frame);
        }
    }

    fn ratio_allows_team(&mut self, battle: &mut Battle, frame: u32, key: &str) -> bool {
        let settings = self.houses.get(key);
        let active = self.ai_on.get(key).copied().unwrap_or(false);
        if settings.is_some_and(|s| s.passive) || (settings.is_none() && !active) {
            return false;
        }
        let delay = self.team_delays[self.difficulty.ai_row()].max(1);
        let due = self
            .next_tick
            .get(key)
            .copied()
            .unwrap_or_else(|| settings.map_or(0, |s| delay.saturating_add(s.phase)));
        if frame < due {
            return false;
        }
        let next = frame.saturating_add(delay);
        if let Some(deadline) = self.next_tick.get_mut(key) {
            *deadline = next;
        } else {
            self.next_tick.insert(key.to_owned(), next);
        }
        // The ratio test precedes the trigger switch, even with an empty catalog.
        let ratio = self.ratio.get(key).copied().unwrap_or(100).max(0) as u32;
        battle.next_ai_choice(1..=100) <= ratio && active
    }

    /// Run due houses; returns CreateTeam picks (also stored in `self.picks`).
    ///
    /// `house_order` / `house_slots` are parallel: already-normalized names and their
    /// population slots. Slots drive ownership counts; names keep control-surface maps.
    pub(crate) fn pick(
        &mut self,
        battle: &mut Battle,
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
        let total_cap = self.total_cap[row];
        let min_def = self.min_defense[row];
        let max_def = self.max_defense[row];

        for (index, house_key) in house_order.iter().enumerate() {
            if house_key.is_empty() {
                continue;
            }
            let admitted = self
                .houses
                .get_mut(house_key)
                .and_then(|house| house.admitted_frame.take())
                == Some(tick);
            // Script-only houses can enter recruitment without a production pass.
            if !admitted && !self.ratio_allows_team(battle, tick, house_key) {
                continue;
            }

            let obs = self.obs.get(house_key).copied().unwrap_or_default();
            let mut team_total = obs.team_total;
            let team_defense = obs.team_defense;
            let side = self
                .houses
                .get(house_key)
                .and_then(|h| h.side)
                .unwrap_or(obs.country_side);
            // Recruiter may have already freed one defense slot and stamped force_defense_full.
            let defense_full =
                team_defense > max_def || self.forced_defense_full.contains(house_key);
            if team_total >= total_cap {
                continue;
            }

            let Some(&owner) = house_slots.get(index) else {
                continue;
            };
            let house_slot = Some(owner as u32);
            let rival = obs
                .rival
                .and_then(|slot| house_slots.iter().position(|&id| id == slot))
                .and_then(|i| house_order.get(i));
            let enemy = rival
                .cloned()
                .or_else(|| self.resolve_enemy(house_key, house_order));
            let destination = enemy.as_ref().and_then(|name| self.obs.get(name));
            let enemy_slot = enemy.as_ref().and_then(|e| {
                house_order
                    .iter()
                    .zip(house_slots.iter())
                    .find(|(n, _)| *n == e)
                    .map(|(_, &s)| s as u32)
            });
            let needs_defense = enemy.is_none() || (self.use_min_defense && team_defense < min_def);

            self.eligible.clear();
            for (ti, trigger) in self.triggers.iter().enumerate() {
                if !trigger.enabled {
                    continue;
                }
                if !self.diff_allows(trigger.difficulties) {
                    continue;
                }
                if !self.owner_matches(&trigger.owner, house_key) {
                    continue;
                }
                if !self.side_matches(trigger.side_index, side) {
                    continue;
                }
                let primary = self.teams.get(&trigger.primary_team);
                let secondary = trigger
                    .secondary_team
                    .as_ref()
                    .and_then(|id| self.teams.get(id));
                let first_defends = primary.is_some_and(|team| team.base_defense);
                let base_defense = match secondary {
                    None => first_defends,
                    Some(other) if self.require_both_defense_teams => {
                        first_defends && other.base_defense
                    }
                    Some(other) => first_defends || other.base_defense,
                };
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
                // The weighted choice is atomic. A blocked escort excludes
                // the whole pick, before it consumes a draw or a team slot.
                if let Some(target) = destination
                    && [primary, secondary]
                        .into_iter()
                        .flatten()
                        .any(|meta| !meta.route.allows(battle, obs.base, target.base))
                {
                    continue;
                }
                if !self.team_available(trigger, owner) {
                    continue;
                }
                self.eligible.push(ti);
            }

            if let Some(sel) = self.select_weighted(battle) {
                let trigger = &self.triggers[sel];
                let teams = [Some(&trigger.primary_team), trigger.secondary_team.as_ref()];
                for team_id in teams.into_iter().flatten() {
                    if team_total >= total_cap {
                        break;
                    }
                    self.picks.push(TeamPick {
                        trigger_id: trigger.id.clone(),
                        team_id: team_id.clone(),
                        house: house_key.clone(),
                        owner,
                    });
                    team_total = team_total.saturating_add(1);
                }
            }
        }
        &self.picks
    }

    pub(super) fn bind_route<'a>(
        &mut self,
        team: &str,
        members: impl Iterator<Item = (&'a str, bool, i32)>,
    ) {
        if let Some(meta) = self.teams.get_mut(team)
            && !meta.base_defense
        {
            meta.route = route::Route::compile(members);
        }
    }

    pub(in crate::mission) fn uses_regions(&self) -> bool {
        !self.triggers.is_empty()
    }

    fn load_teams(&mut self, index: &SectionIndex<'_>) {
        let Some(list) = index.get("TeamTypes") else {
            return;
        };
        for (_, id) in list {
            let id = id.trim();
            if id.is_empty() || is_none(id) {
                continue;
            }
            let key = normalize(id);
            if self.teams.contains_key(&key) {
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
                    route: route::Route::default(),
                },
            );
        }
    }

    fn load_houses(&mut self, map: &SectionIndex<'_>, rules: Option<&SectionIndex<'_>>) {
        let Some(houses) = map.get("Houses") else {
            return;
        };
        let player = map.get("Basic").and_then(|e| entry(e, "Player"));
        let countries = rules
            .and_then(|index| index.get("Countries"))
            .unwrap_or_default();
        let sides = rules
            .and_then(|index| index.get("Sides"))
            .or_else(|| map.get("Sides"));
        for (ordinal, (_, name)) in houses.iter().enumerate() {
            let key = normalize(name);
            if key.is_empty() || is_none(&key) {
                continue;
            }
            let fields = map.get(&key).unwrap_or_default();
            let country = normalize(crate::rules::house_country(
                entry(fields, "Country"),
                countries,
            ));
            let country_field = |field: &str| {
                map.get(&country)
                    .and_then(|e| entry(e, field))
                    .or_else(|| rules?.get(&country).and_then(|e| entry(e, field)))
            };
            let side = country_field("Side").and_then(|name| {
                let index = sides?
                    .iter()
                    .position(|(k, _)| k.eq_ignore_ascii_case(name))?;
                u8::try_from(index).ok()
            });
            let passive = player.is_some_and(|p| p.eq_ignore_ascii_case(&key))
                || entry(fields, "PlayerControl").is_some_and(parse_bool_flag)
                || country_field("MultiplayPassive").is_some_and(parse_bool_flag);
            if let Some(value) = entry(fields, "RatioAITriggerTeam").and_then(parse_i32) {
                self.ratio.insert(key.clone(), value);
            }
            self.houses.insert(
                key,
                HouseSettings {
                    country,
                    side,
                    phase: (ordinal as u32).saturating_mul(HOUSE_PHASE_TICKS),
                    passive,
                    admitted_frame: None,
                },
            );
        }
    }

    fn load_triggers(
        &mut self,
        source: &SectionIndex<'_>,
        global: bool,
        type_index: &mut HashMap<String, u32>,
        type_names: &mut Vec<String>,
    ) {
        let Some(list) = source.get("AITriggerTypes") else {
            return;
        };
        for (id, csv) in list {
            let key = normalize(id);
            if key.is_empty() || is_none(&key) {
                continue;
            }
            // A local replacement keeps its slot and enable bit. New map rows
            // start disabled. The scenario switches are applied after both passes.
            let slot = self.by_id.get(&key).copied();
            let enabled = slot.map_or(global, |i| self.triggers[i].enabled);
            let Some(mut def) = parse_trigger(&key, csv, enabled, type_index, type_names) else {
                continue;
            };
            def.global = global;
            if let Some(i) = slot {
                self.triggers[i] = def;
            } else {
                self.by_id.insert(key, self.triggers.len());
                self.triggers.push(def);
            }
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
            || self
                .houses
                .get(house)
                .is_some_and(|h| h.country == trigger_owner)
    }

    fn side_matches(&self, side_index: i32, country_side: u8) -> bool {
        if !(1..=3).contains(&side_index) {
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
                self.obs.get(enemy).is_some_and(|o| o.power_surplus < 100)
            }
            ConditionKind::EnemyPowerRed => {
                let Some(enemy) = enemy else {
                    return false;
                };
                self.obs.get(enemy).is_some_and(|o| o.power_surplus < 0)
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

    fn team_available(&self, trigger: &TriggerDef, owner: usize) -> bool {
        let check = |team_id: &str| -> bool {
            let Some(meta) = self.teams.get(team_id) else {
                return false;
            };
            // Trigger ownership is checked separately. TeamType.House is
            // the default for creation without a requesting house.
            if meta.max >= 0 {
                let reserved = self.reserved(team_id, owner);
                if reserved >= meta.max as u32 {
                    return false;
                }
            }
            true
        };
        if !check(&trigger.primary_team) {
            return false;
        }
        if let Some(sec) = &trigger.secondary_team
            && !check(sec)
        {
            return false;
        }
        true
    }

    fn select_weighted(&self, battle: &mut Battle) -> Option<usize> {
        // Walk the authored order twice. Keep the accumulator at the same
        // 32-bit width as the random draw, including sums crossing its boundary.
        let mut priority = false;
        let mut total = 0_u32;
        for &ti in &self.eligible {
            let weight = self.triggers[ti].record.weight as u32;
            if weight == WEIGHT_PRIORITY && !priority {
                total = 0;
                priority = true;
            }
            if !priority || weight == WEIGHT_PRIORITY {
                total = total.wrapping_add(weight);
            }
        }
        if total == 0 {
            return None;
        }
        let roll = battle.next_ai_choice(1..=total);
        let mut sum = 0_u32;
        for &ti in &self.eligible {
            let weight = self.triggers[ti].record.weight as u32;
            if !priority || weight == WEIGHT_PRIORITY {
                sum = sum.wrapping_add(weight);
                if roll <= sum {
                    return Some(ti);
                }
            }
        }
        None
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
        if o.is_empty() || is_none(o) || o.eq_ignore_ascii_case("<all>") {
            "<ALL>".to_string()
        } else {
            normalize(o)
        }
    };
    let cond_type = parse_i32(fields[4])?;
    let kind = ConditionKind::from_i32(cond_type)?;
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
    let current = parse_weight(fields[7])?;
    let weight_min = parse_weight(fields[8])?;
    let weight_max = parse_weight(fields[9])?;
    let side_index = parse_i32(fields[12]).unwrap_or(0);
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
    let object_raw = fields[5].trim();
    let object = if object_raw.is_empty() || is_none(object_raw) {
        None
    } else {
        intern_type_name(object_raw, type_index, type_names)
    };
    Some(TriggerDef {
        id: normalize(id),
        primary_team: primary,
        secondary_team: secondary,
        owner,
        condition: Condition { kind, object, cmp },
        record: WeightRecord {
            weight: f64::from(current),
            ..WeightRecord::default()
        },
        weight_min,
        weight_max,
        side_index,
        global: false,
        difficulties,
        enabled,
    })
}

/// The three authored weights are decimal numbers converted toward zero.
/// Store their low unsigned word before applying any outcome feedback.
fn parse_weight(raw: &str) -> Option<u32> {
    let n = raw.trim().parse::<f64>().ok()?;
    let lower = i64::MIN as f64;
    (lower..-lower).contains(&n).then_some(n as i64 as u32)
}

fn parse_scalar(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let n = match raw.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f64>().ok()? / 100.0,
        None => raw.parse::<f64>().ok()?,
    };
    n.is_finite().then_some(n)
}

fn read_i32_le_hex(hex: &str, byte_offset: usize) -> Option<i32> {
    let start = byte_offset * 2;
    let end = start + 8;
    if end > hex.len() {
        return None;
    }
    let mut bytes = [0u8; 4];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let s = start + i * 2;
        *byte = u8::from_str_radix(&hex[s..s + 2], 16).ok()?;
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
    let idx = u32::try_from(type_index.len()).ok()?;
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
#[path = "house_ai/tests.rs"]
mod tests;
