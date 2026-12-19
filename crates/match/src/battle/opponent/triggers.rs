//! Skirmish AITriggerTypes selection and team recruitment intents.
//! Integer stand-in for ScenarioTeamRuntime.runAiTriggers / startAiTriggerTeam /
//! chooseNativeTeamProduction need emission — no preset wave counters.

use super::tactics::TeamNeed;

/// Max catalogued AITrigger rows per seat (fixed storage).
const TRIGGER_CAP: usize = 48;
/// Max TaskForce member rows per trigger team.
const FORCE_CAP: usize = 8;
/// Weight that forces exclusive selection (retail priority band).
const WEIGHT_PRIORITY: i32 = 5000;

/// Default TeamDelays hard / medium / easy (multiplayer row).
/// Skirmish seats evaluate on the plan cadence; keep delays short enough that
/// successive AITrigger picks can follow a completed recruit within one skirmish.
pub(super) const DEFAULT_TEAM_DELAYS: [u32; 3] = [45, 60, 90];
/// Default TotalAITeamCap.
pub(super) const DEFAULT_TOTAL_CAP: [u32; 3] = [30, 30, 30];
pub(super) const DEFAULT_MIN_DEFENSE: [u32; 3] = [1, 1, 1];
pub(super) const DEFAULT_MAX_DEFENSE: [u32; 3] = [2, 2, 2];
pub(super) const DEFAULT_SUCCESS_DELTA: i32 = 1;
pub(super) const DEFAULT_FAILURE_DELTA: i32 = -1;
pub(super) const DEFAULT_TRACK_COEFF: i32 = 1;

/// Built-in skirmish assault TaskForce sizes when no map/rules catalog is bound.
/// These are team composition quotas (AITrigger TaskForce), not attack-wave gates.
pub(super) const DEFAULT_ASSAULT_INF: u32 = 3;
pub(super) const DEFAULT_ASSAULT_VEH: u32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i8)]
pub(super) enum ConditionKind {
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
    pub(super) fn from_i32(v: i32) -> Option<Self> {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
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

/// One TaskForce member type demand.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ForceMember {
    pub class: u8,
    pub count: u16,
    pub cost: u32,
    pub type_bytes: [u8; 24],
    pub type_len: u8,
}

impl ForceMember {
    pub(super) fn with_type(mut self, id: &str) -> Self {
        let bytes = id.as_bytes();
        let n = bytes.len().min(self.type_bytes.len());
        self.type_bytes[..n].copy_from_slice(&bytes[..n]);
        self.type_len = n as u8;
        self
    }

    pub(super) fn type_id(&self) -> Option<&str> {
        if self.type_len == 0 {
            return None;
        }
        std::str::from_utf8(&self.type_bytes[..self.type_len as usize]).ok()
    }
}

#[derive(Clone, Copy, Debug)]
struct TriggerDef {
    /// Catalog slot index used as stable id for weight records.
    slot: u16,
    condition: ConditionKind,
    /// Ownership / cash comparator operand (when applicable).
    cmp: Option<(Comparator, i32)>,
    /// Object type name for Owns conditions (empty = none).
    object: [u8; 24],
    object_len: u8,
    weight_current: i32,
    weight_min: i32,
    weight_max: i32,
    side_index: i32,
    base_defense: bool,
    skirmish: bool,
    easy: bool,
    medium: bool,
    hard: bool,
    enabled: bool,
    /// Primary TaskForce members.
    force: [ForceMember; FORCE_CAP],
    force_len: u8,
    /// Desired living combat size before attack release (sum of force counts).
    desired: u16,
}

impl Default for TriggerDef {
    fn default() -> Self {
        Self {
            slot: 0,
            condition: ConditionKind::None,
            cmp: None,
            object: [0; 24],
            object_len: 0,
            weight_current: 50,
            weight_min: 30,
            weight_max: 70,
            side_index: 0,
            base_defense: false,
            skirmish: true,
            easy: true,
            medium: true,
            hard: true,
            enabled: true,
            force: [ForceMember::default(); FORCE_CAP],
            force_len: 0,
            desired: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct WeightRecord {
    weight: i32,
    attempts: u32,
    successes: u32,
}

/// Live observation snapshot for condition evaluation (no heap).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TriggerObs {
    pub credits: i32,
    /// power - drain (yellow < 100, red < 0).
    pub power_surplus: i32,
    pub iron_nearly: bool,
    pub chrono_nearly: bool,
    /// Country side 0..=2 for authored sideIndex 1..=3.
    pub country_side: u8,
    pub team_total: u32,
    pub team_defense: u32,
    pub enemy_credits: i32,
    pub enemy_power: i32,
    /// Own living count for a named type (HouseOwns).
    pub own_type_count: i32,
    /// Enemy living count for a named type (EnemyOwns).
    pub enemy_type_count: i32,
    /// Neutral / civilian living count for a named type.
    pub neutral_type_count: i32,
}

/// One weighted CreateTeam pick ready for squad production.
#[derive(Clone, Copy, Debug)]
pub(super) struct TeamPick {
    pub trigger_slot: u16,
    pub base_defense: bool,
    pub desired: u16,
}

/// Active recruit request remaining counts (per class / type).
#[derive(Clone, Debug, Default)]
struct ActiveRecruit {
    trigger_slot: u16,
    created_tick: u32,
    base_defense: bool,
    desired: u16,
    /// Remaining force members to produce.
    force: [ForceMember; FORCE_CAP],
    force_len: u8,
    /// Produced toward this team (combat mobiles counted for release).
    produced: u16,
}

/// Per-seat skirmish AITrigger engine.
#[derive(Clone, Debug)]
pub(super) struct TriggerEngine {
    triggers: [TriggerDef; TRIGGER_CAP],
    trigger_len: u8,
    weights: [WeightRecord; TRIGGER_CAP],
    next_tick: u32,
    team_delays: [u32; 3],
    total_cap: [u32; 3],
    min_defense: [u32; 3],
    max_defense: [u32; 3],
    use_min_defense: bool,
    success_delta: i32,
    failure_delta: i32,
    track_coeff: i32,
    /// RatioOfAITriggerTeams percent (default 100).
    ratio: i32,
    /// Skirmish seats stay armed; campaign uses house switches.
    armed: bool,
    active: Option<ActiveRecruit>,
    /// Scratch eligible indices.
    eligible: [u8; TRIGGER_CAP],
    eligible_len: u8,
    rng: u32,
    /// Default assault installed (faction roster).
    defaults_ready: bool,
    /// Active + completed defense team count (MinimumAIDefensiveTeams gate).
    defense_teams: u32,
    /// Active + completed total AI teams (TotalAITeamCap gate).
    total_teams: u32,
}

impl Default for TriggerEngine {
    fn default() -> Self {
        Self {
            triggers: [TriggerDef::default(); TRIGGER_CAP],
            trigger_len: 0,
            weights: [WeightRecord::default(); TRIGGER_CAP],
            next_tick: 0,
            team_delays: DEFAULT_TEAM_DELAYS,
            total_cap: DEFAULT_TOTAL_CAP,
            min_defense: DEFAULT_MIN_DEFENSE,
            max_defense: DEFAULT_MAX_DEFENSE,
            use_min_defense: true,
            success_delta: DEFAULT_SUCCESS_DELTA,
            failure_delta: DEFAULT_FAILURE_DELTA,
            track_coeff: DEFAULT_TRACK_COEFF,
            ratio: 100,
            armed: true,
            active: None,
            eligible: [0; TRIGGER_CAP],
            eligible_len: 0,
            rng: 0xC3A1_u32,
            defaults_ready: false,
            defense_teams: 0,
            total_teams: 0,
        }
    }
}

impl TriggerEngine {
    pub(super) fn new(side: u8) -> Self {
        let mut eng = Self::default();
        eng.rng = 0xC3A1_u32.wrapping_mul(u32::from(side).wrapping_add(1));
        eng
    }

    pub(super) fn set_armed(&mut self, on: bool) {
        self.armed = on;
    }

    pub(super) fn set_ratio(&mut self, ratio: i32) {
        self.ratio = ratio.clamp(0, 100);
    }

    pub(super) fn set_team_delays(&mut self, delays: [u32; 3]) {
        self.team_delays = delays.map(|d| d.max(1));
    }

    pub(super) fn set_caps(&mut self, total: [u32; 3], min_def: [u32; 3], max_def: [u32; 3]) {
        self.total_cap = total;
        self.min_defense = min_def;
        self.max_defense = max_def;
    }

    pub(super) fn set_weight_deltas(&mut self, success: i32, failure: i32, track: i32) {
        self.success_delta = success;
        self.failure_delta = failure;
        self.track_coeff = track;
    }

    pub(super) fn set_use_min_defense(&mut self, on: bool) {
        self.use_min_defense = on;
    }

    pub(super) fn set_seed(&mut self, seed: u32) {
        self.rng = if seed == 0 { 0xC3A1 } else { seed };
    }

    pub(super) fn has_catalog(&self) -> bool {
        self.trigger_len > 0
    }

    pub(super) fn active_desired(&self) -> Option<u16> {
        self.active.as_ref().map(|a| a.desired)
    }

    pub(super) fn active_produced(&self) -> u16 {
        self.active.as_ref().map(|a| a.produced).unwrap_or(0)
    }

    pub(super) fn note_mobile_exit(&mut self, harvester: bool) {
        if harvester {
            return;
        }
        if let Some(active) = self.active.as_mut() {
            active.produced = active.produced.saturating_add(1);
        }
    }

    /// True when the active team quota is filled enough to release an attack order.
    pub(super) fn team_ready_to_attack(&self, living_combat: u32) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.base_defense {
            return false;
        }
        let desired = u32::from(active.desired).max(1);
        living_combat >= desired && active.produced >= active.desired
    }

    /// Base-defense recruit finished production (no hunt — keeps defensive cap).
    pub(super) fn defense_team_formed(&self) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        active.base_defense && active.produced >= active.desired
    }

    pub(super) fn active_is_defense(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.base_defense)
    }

    /// Clear active recruit after attack release or liquidation.
    pub(super) fn clear_active(&mut self) {
        if let Some(active) = self.active.take() {
            self.total_teams = self.total_teams.saturating_sub(1);
            if active.base_defense {
                self.defense_teams = self.defense_teams.saturating_sub(1);
            }
        }
    }

    pub(super) fn defense_team_count(&self) -> u32 {
        self.defense_teams
    }

    pub(super) fn total_team_count(&self) -> u32 {
        self.total_teams
    }

    /// Install the built-in skirmish assault + defense triggers for a faction roster.
    /// Replaces an empty catalog only; caller-supplied rows are preserved.
    pub(super) fn ensure_default_assault(
        &mut self,
        inf_id: &str,
        veh_id: &str,
        inf_cost: u32,
        veh_cost: u32,
        country_side: u8,
    ) {
        if self.defaults_ready || self.trigger_len > 0 {
            self.defaults_ready = true;
            return;
        }
        // Assault team: infantry + vehicle TaskForce (Condition none).
        let mut assault = TriggerDef {
            slot: 0,
            condition: ConditionKind::None,
            skirmish: true,
            side_index: i32::from(country_side) + 1,
            weight_current: 70,
            weight_min: 40,
            weight_max: 100,
            desired: (DEFAULT_ASSAULT_INF + DEFAULT_ASSAULT_VEH) as u16,
            ..TriggerDef::default()
        };
        assault.force[0] = ForceMember {
            class: 0,
            count: DEFAULT_ASSAULT_INF as u16,
            cost: inf_cost,
            ..ForceMember::default()
        }
        .with_type(inf_id);
        assault.force[1] = ForceMember {
            class: 1,
            count: DEFAULT_ASSAULT_VEH as u16,
            cost: veh_cost,
            ..ForceMember::default()
        }
        .with_type(veh_id);
        assault.force_len = 2;
        self.push_trigger(assault);
        // Without an authored AITriggerTypes catalog, skip MinimumAIDefensiveTeams
        // gating so the assault TaskForce can fire (structure defenses stay on
        // try_queue_defense). Callers may push_member_trigger base-defense rows.
        self.use_min_defense = false;
        self.defaults_ready = true;
    }

    /// Append one authored trigger (map / rules CSV already parsed by caller).
    pub(super) fn push_member_trigger(
        &mut self,
        condition: ConditionKind,
        cmp: Option<(i32, i32)>,
        object: Option<&str>,
        weight_current: i32,
        weight_min: i32,
        weight_max: i32,
        side_index: i32,
        base_defense: bool,
        difficulties: (bool, bool, bool),
        members: &[ForceMember],
    ) -> bool {
        if self.trigger_len as usize >= TRIGGER_CAP || members.is_empty() {
            return false;
        }
        let cmp = match cmp {
            Some((operand, ty)) => match Comparator::from_i32(ty) {
                Some(c) => Some((c, operand)),
                None => return false,
            },
            None => None,
        };
        let slot = self.trigger_len as u16;
        let mut def = TriggerDef {
            slot,
            condition,
            cmp,
            weight_current,
            weight_min,
            weight_max,
            side_index,
            base_defense,
            skirmish: true,
            easy: difficulties.0,
            medium: difficulties.1,
            hard: difficulties.2,
            enabled: true,
            ..TriggerDef::default()
        };
        if let Some(obj) = object {
            let bytes = obj.as_bytes();
            let n = bytes.len().min(def.object.len());
            def.object[..n].copy_from_slice(&bytes[..n]);
            def.object_len = n as u8;
        }
        let mut desired = 0u16;
        for (i, m) in members.iter().enumerate().take(FORCE_CAP) {
            def.force[i] = *m;
            desired = desired.saturating_add(m.count);
            def.force_len = def.force_len.saturating_add(1);
        }
        def.desired = desired.max(1);
        self.push_trigger(def);
        true
    }

    fn push_trigger(&mut self, def: TriggerDef) {
        let i = self.trigger_len as usize;
        if i >= TRIGGER_CAP {
            return;
        }
        self.weights[i] = WeightRecord {
            weight: def.weight_current,
            attempts: 0,
            successes: 0,
        };
        self.triggers[i] = def;
        self.trigger_len = self.trigger_len.saturating_add(1);
    }

    /// Evaluate due triggers; start a recruit when selected and no active request.
    /// Returns the pick when a new team starts (caller feeds SquadProduction).
    pub(super) fn tick(
        &mut self,
        tick: u32,
        level: u8,
        obs: TriggerObs,
        enemy_present: bool,
        draw_ratio: u32,
    ) -> Option<TeamPick> {
        if !self.armed || self.trigger_len == 0 {
            return None;
        }
        if self.active.is_some() {
            return None;
        }
        if tick < self.next_tick {
            return None;
        }
        let row = difficulty_row(level);
        let delay = self.team_delays[row].max(1);
        self.next_tick = tick.saturating_add(delay);

        if draw_ratio > self.ratio.max(0) as u32 {
            return None;
        }
        let team_total = self.total_teams.max(obs.team_total);
        let team_defense = self.defense_teams.max(obs.team_defense);
        if team_total >= self.total_cap[row] {
            return None;
        }

        // When UseMinDefenseRule is off (built-in assault catalog), allow
        // non-defense teams without an enemy / defensive filler. Also skip the
        // gate when the catalog has no defense rows — otherwise authored cash /
        // owns triggers would never become eligible.
        let has_defense_row = self.triggers[..self.trigger_len as usize]
            .iter()
            .any(|t| t.enabled && t.base_defense);
        let needs_defense = self.use_min_defense
            && has_defense_row
            && (!enemy_present || team_defense < self.min_defense[row]);
        let defense_full = team_defense >= self.max_defense[row];

        self.eligible_len = 0;
        for i in 0..self.trigger_len as usize {
            let t = &self.triggers[i];
            if !t.enabled || !t.skirmish {
                continue;
            }
            if !diff_allows(t, level) {
                continue;
            }
            if !side_matches(t.side_index, obs.country_side) {
                continue;
            }
            if t.base_defense {
                if defense_full {
                    continue;
                }
            } else if needs_defense {
                continue;
            }
            if !self.condition_met(t, &obs, enemy_present) {
                continue;
            }
            if (self.eligible_len as usize) < TRIGGER_CAP {
                self.eligible[self.eligible_len as usize] = i as u8;
                self.eligible_len = self.eligible_len.saturating_add(1);
            }
        }

        let sel = self.select_weighted()?;
        let trigger = self.triggers[sel];
        self.active = Some(ActiveRecruit {
            trigger_slot: trigger.slot,
            created_tick: tick,
            base_defense: trigger.base_defense,
            desired: trigger.desired.max(1),
            force: trigger.force,
            force_len: trigger.force_len,
            produced: 0,
        });
        self.total_teams = self.total_teams.saturating_add(1);
        if trigger.base_defense {
            self.defense_teams = self.defense_teams.saturating_add(1);
        }
        Some(TeamPick {
            trigger_slot: trigger.slot,
            base_defense: trigger.base_defense,
            desired: trigger.desired.max(1),
        })
    }

    /// Emit TeamNeed rows for the active recruit into `offer`.
    /// Remaining counts subtract already-produced mobiles in TaskForce order so
    /// squad production stops at the team quota instead of over-recruiting.
    /// Seat code must also gate on the soft army cap (`MAX_ARMY`) before calling
    /// `try_queue_squad` so completed teams do not keep re-recruiting past the field limit.
    pub(super) fn emit_needs(&self, offer: &mut dyn FnMut(TeamNeed)) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let mut produced_left = active.produced;
        for i in 0..active.force_len as usize {
            let m = active.force[i];
            if m.count == 0 {
                continue;
            }
            let want = m.count;
            let done = produced_left.min(want);
            produced_left = produced_left.saturating_sub(done);
            let remain = want.saturating_sub(done);
            if remain == 0 {
                continue;
            }
            let mut need = TeamNeed {
                index: i as u16,
                count: i32::from(remain),
                created_tick: active.created_tick,
                class: m.class,
                cost: m.cost,
                ..TeamNeed::default()
            };
            if let Some(tid) = m.type_id() {
                need = need.with_type_id(tid);
            }
            offer(need);
        }
    }

    /// Record team outcome and clear active when finished or failed.
    pub(super) fn record_outcome(&mut self, succeeded: bool) {
        let Some(active) = self.active.take() else {
            return;
        };
        // Assault completions free the total-cap slot for the next pick.
        // Defense completions keep MinimumAIDefensiveTeams occupancy.
        if !active.base_defense {
            self.total_teams = self.total_teams.saturating_sub(1);
        }
        let slot = active.trigger_slot as usize;
        if slot >= self.trigger_len as usize {
            return;
        }
        let def = self.triggers[slot];
        let record = &mut self.weights[slot];
        let track = record.successes as i32 - (record.attempts as i32) / 2;
        let delta = if succeeded {
            self.success_delta.saturating_add(track.max(0))
        } else {
            self.failure_delta
                .saturating_add((track * self.track_coeff).min(0))
        };
        let next = record.weight.saturating_add(delta);
        record.weight = next.clamp(def.weight_min, def.weight_max);
        record.attempts = record.attempts.saturating_add(1);
        if succeeded {
            record.successes = record.successes.saturating_add(1);
        }
    }

    fn condition_met(&self, trigger: &TriggerDef, obs: &TriggerObs, enemy_present: bool) -> bool {
        match trigger.condition {
            ConditionKind::None => true,
            ConditionKind::HouseOwns => {
                let Some((cmp, operand)) = trigger.cmp else {
                    return false;
                };
                cmp.test(obs.own_type_count, operand)
            }
            ConditionKind::EnemyOwns => {
                if !enemy_present {
                    return false;
                }
                let Some((cmp, operand)) = trigger.cmp else {
                    return false;
                };
                cmp.test(obs.enemy_type_count, operand)
            }
            ConditionKind::NeutralOwns => {
                let Some((cmp, operand)) = trigger.cmp else {
                    return false;
                };
                cmp.test(obs.neutral_type_count, operand)
            }
            ConditionKind::EnemyCashExceeds => {
                if !enemy_present {
                    return false;
                }
                let Some((cmp, operand)) = trigger.cmp else {
                    return false;
                };
                cmp.test(obs.enemy_credits, operand)
            }
            ConditionKind::EnemyPowerYellow => enemy_present && obs.enemy_power < 100,
            ConditionKind::EnemyPowerRed => enemy_present && obs.enemy_power < 0,
            ConditionKind::IronNearly => obs.iron_nearly,
            ConditionKind::ChronoNearly => obs.chrono_nearly,
        }
    }

    fn select_weighted(&mut self) -> Option<usize> {
        let n = self.eligible_len as usize;
        if n == 0 {
            return None;
        }
        let mut priority = false;
        let mut total: i64 = 0;
        for &ei in self.eligible[..n].iter() {
            let w = self.weights[ei as usize].weight;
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
        let mut band_total: i64 = 0;
        for &ei in self.eligible[..n].iter() {
            let w = self.weights[ei as usize].weight;
            if priority {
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
        for &ei in self.eligible[..n].iter() {
            let w = self.weights[ei as usize].weight;
            let take = if priority {
                w == WEIGHT_PRIORITY
            } else {
                w > 0
            };
            if !take {
                continue;
            }
            roll -= i64::from(w);
            if roll <= 0 {
                return Some(ei as usize);
            }
        }
        self.eligible[..n].last().map(|&e| e as usize)
    }

    fn rand_inclusive(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = if x == 0 { 0xC3A1 } else { x };
        let span = hi.saturating_sub(lo).saturating_add(1);
        lo.saturating_add(x % span)
    }
}

fn difficulty_row(level: u8) -> usize {
    match level {
        3 => 0,
        1 => 2,
        _ => 1,
    }
}

fn diff_allows(t: &TriggerDef, level: u8) -> bool {
    match level {
        1 => t.easy,
        3 => t.hard,
        _ => t.medium,
    }
}

fn side_matches(side_index: i32, country_side: u8) -> bool {
    if side_index < 1 || side_index > 3 {
        return true;
    }
    i32::from(country_side) == side_index - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_assault_emits_needs_and_releases() {
        let mut eng = TriggerEngine::new(1);
        eng.ensure_default_assault("E1", "HTNK", 200, 900, 1);
        assert!(eng.has_catalog());
        let obs = TriggerObs {
            country_side: 1,
            ..TriggerObs::default()
        };
        let pick = eng.tick(0, 2, obs, true, 1);
        assert!(pick.is_some());
        let mut needs = 0u32;
        eng.emit_needs(&mut |_| needs += 1);
        assert_eq!(needs, 2);
        for _ in 0..5 {
            eng.note_mobile_exit(false);
        }
        assert!(eng.team_ready_to_attack(5));
        eng.record_outcome(true);
        assert!(eng.active.is_none());
    }

    #[test]
    fn condition_enemy_cash_gates_selection() {
        let mut eng = TriggerEngine::new(2);
        let member = ForceMember {
            class: 0,
            count: 1,
            cost: 100,
            ..ForceMember::default()
        }
        .with_type("E1");
        assert!(eng.push_member_trigger(
            ConditionKind::EnemyCashExceeds,
            Some((500, 4)), // Greater, operand 500
            None,
            50,
            10,
            100,
            0,
            false,
            (true, true, true),
            &[member],
        ));
        let poor = TriggerObs {
            enemy_credits: 100,
            country_side: 0,
            ..TriggerObs::default()
        };
        assert!(eng.tick(0, 2, poor, true, 1).is_none());
        eng.next_tick = 0;
        let rich = TriggerObs {
            enemy_credits: 900,
            country_side: 0,
            ..TriggerObs::default()
        };
        assert!(eng.tick(0, 2, rich, true, 1).is_some());
    }

    #[test]
    fn defense_full_blocks_defense_triggers() {
        let mut eng = TriggerEngine::new(1);
        eng.use_min_defense = true;
        let member = ForceMember {
            class: 0,
            count: 1,
            cost: 100,
            ..ForceMember::default()
        }
        .with_type("E1");
        assert!(eng.push_member_trigger(
            ConditionKind::None,
            None,
            None,
            50,
            10,
            100,
            0,
            true,
            (true, true, true),
            &[member],
        ));
        eng.defense_teams = 10;
        let obs = TriggerObs {
            team_defense: 10,
            country_side: 0,
            ..TriggerObs::default()
        };
        // Defense-full blocks further IsBaseDefense picks.
        assert!(eng.tick(0, 2, obs, false, 1).is_none());
    }
}
