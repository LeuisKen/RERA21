//! Skirmish AITriggerTypes selection and team recruitment intents.
//! Integer stand-in for ScenarioTeamRuntime.runAiTriggers / startAiTriggerTeam /
//! chooseNativeTeamProduction need emission — no preset wave counters.

mod routes;

use super::tactics::TeamNeed;

/// Weight that forces exclusive selection (retail priority band).
const WEIGHT_PRIORITY: i32 = 5000;

/// Legacy intervals for hard / medium / easy when a row is absent from the INI.
pub(super) const DEFAULT_TEAM_DELAYS: [u32; 3] = [45, 60, 90];
/// Offset between initial team checks for consecutive players, in simulation ticks.
const OPENING_SEAT_SPACING: u32 = 175;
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
#[derive(Clone, Debug, Default)]
pub(super) struct ForceMember {
    pub class: u8,
    pub count: u32,
    pub cost: u32,
    type_name: Option<std::sync::Arc<str>>,
}

impl ForceMember {
    pub(super) fn with_type(mut self, id: &str) -> Self {
        self.type_name = (!id.is_empty()).then(|| id.into());
        self
    }

    pub(super) fn type_id(&self) -> Option<&str> {
        self.type_name.as_deref()
    }
}

#[derive(Clone, Debug)]
struct TriggerDef {
    /// Catalog slot index used as stable id for weight records.
    slot: usize,
    rule: Option<usize>,
    // Multiple triggers may recruit one team type with a shared Max.
    team: usize,
    condition: ConditionKind,
    /// Ownership / cash comparator operand (when applicable).
    cmp: Option<(Comparator, i32)>,
    /// Object type name for Owns conditions (empty = none).
    object: Option<std::sync::Arc<str>>,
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
    force: Vec<ForceMember>,
    /// Desired living combat size before attack release (sum of force counts).
    desired: u32,
}

impl Default for TriggerDef {
    fn default() -> Self {
        Self {
            slot: 0,
            rule: None,
            team: 0,
            condition: ConditionKind::None,
            cmp: None,
            object: None,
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
            force: Vec::new(),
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
    pub trigger_slot: usize,
    pub base_defense: bool,
    pub desired: u32,
}

/// Active recruit request remaining counts (per class / type).
#[derive(Clone, Debug, Default)]
struct ActiveRecruit {
    trigger_slot: usize,
    created_tick: u32,
    base_defense: bool,
    desired: u32,
    /// Remaining force members to produce.
    force: Vec<ForceMember>,
    /// Produced toward this team (combat mobiles counted for release).
    produced: u32,
}

#[derive(Clone, Debug)]
struct Formation {
    route: Option<routes::Route>,
    team: usize,
    defending: bool,
    ids: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Response {
    attacker: u32,
    building: u32,
    rescue: bool,
}

/// Per-seat skirmish AITrigger engine.
#[derive(Clone, Debug)]
pub(super) struct TriggerEngine {
    triggers: Vec<TriggerDef>,
    weights: Vec<WeightRecord>,
    // Id and demand row of each delivery into the current team.
    assigned: Vec<(u32, usize)>,
    deployed: Vec<Formation>,
    responders: std::collections::BTreeMap<u32, Response>,
    support: Option<routes::Support>,
    authored: bool,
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
    eligible: Vec<usize>,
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
            triggers: Vec::new(),
            weights: Vec::new(),
            assigned: Vec::new(),
            deployed: Vec::new(),
            responders: Default::default(),
            support: None,
            authored: false,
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
            eligible: Vec::new(),
            defaults_ready: false,
            defense_teams: 0,
            total_teams: 0,
        }
    }
}

impl TriggerEngine {
    pub(super) fn bind_loaded(&mut self, general: &crate::rules::General) {
        fn resolve(rows: [Option<u32>; 3], fallback: [u32; 3]) -> [u32; 3] {
            std::array::from_fn(|i| rows[i].unwrap_or(fallback[i]))
        }
        let ai = &general.skirmish_ai;
        self.set_team_delays(resolve(ai.team_delays, DEFAULT_TEAM_DELAYS));
        self.set_caps(
            resolve(ai.total_cap, DEFAULT_TOTAL_CAP),
            resolve(ai.min_defense, DEFAULT_MIN_DEFENSE),
            resolve(ai.max_defense, DEFAULT_MAX_DEFENSE),
        );
        if let Some(enabled) = ai.use_min_defense {
            self.set_use_min_defense(enabled);
        }
        self.set_weight_deltas(
            ai.success_delta.unwrap_or(DEFAULT_SUCCESS_DELTA),
            ai.failure_delta.unwrap_or(DEFAULT_FAILURE_DELTA),
            ai.track_coefficient.unwrap_or(DEFAULT_TRACK_COEFF),
        );
    }

    /// The first deadline is absolute from match start. Rebinding rules and
    /// delayed production opportunities must not restart this timer.
    pub(super) fn arm_opening(
        &mut self,
        b: &rera21_sim::battle::Battle,
        side: u8,
        level: u8,
        general: &crate::rules::General,
    ) {
        let row = difficulty_row(level);
        if self.next_tick != 0 || general.skirmish_ai.team_delays[row].is_none() {
            return;
        }
        // Count enabled seats before this one, including the human. Owner ids
        // can contain holes for closed seats and campaign-only owners.
        let ordinal = (0..side).filter(|&owner| b.is_combatant(owner)).count() as u32;
        self.next_tick = self.team_delays[row].saturating_add(ordinal * OPENING_SEAT_SPACING);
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

    pub(super) fn has_catalog(&self) -> bool {
        !self.triggers.is_empty()
    }

    pub(super) fn active_desired(&self) -> Option<u32> {
        self.active.as_ref().map(|a| a.desired)
    }

    pub(super) fn active_produced(&self) -> u32 {
        self.active.as_ref().map(|a| a.produced).unwrap_or(0)
    }

    #[cfg(test)]
    fn note_mobile_exit(&mut self, type_id: &str, harvester: bool) {
        self.accept_delivery(type_id, harvester, self.assigned.len() as u32 + 1);
    }

    /// Match the actual delivery once, regardless of the factory completion order.
    pub(super) fn accept_delivery(&mut self, type_id: &str, harvester: bool, id: u32) {
        if harvester || self.assigned.iter().any(|&(unit, _)| unit == id) {
            return;
        }
        if let Some(active) = self.active.as_mut() {
            for (row, member) in active.force.iter_mut().enumerate() {
                if member.count == 0
                    || !member.type_id().is_some_and(|id| super::eq_id(id, type_id))
                {
                    continue;
                }
                self.assigned.push((id, row));
                member.count -= 1;
                active.produced = active.produced.saturating_add(1);
                return;
            }
        }
        if let Some(wing) = &mut self.support {
            wing.accept(type_id, id);
        }
    }

    /// Only recruited units receive this team's command. A liquidation,
    /// by contrast, can use the entire available roster.
    pub(super) fn eligible_for_assault(&self, id: u32) -> bool {
        self.active.is_none() || self.assigned.iter().any(|&(unit, _)| unit == id)
    }

    pub(super) fn recruits(&self) -> impl Iterator<Item = u32> + '_ {
        self.assigned.iter().map(|&(id, _)| id)
    }

    pub(super) fn retain_dispatched(&mut self, sent: impl Fn(u32) -> bool) {
        self.assigned.retain(|&(id, _)| sent(id));
    }

    pub(super) fn is_authored(&self) -> bool {
        self.authored
    }

    /// Reopen a slot if its recruit dies or changes owners before departure.
    pub(super) fn update_rosters(&mut self, b: &super::Battle, side: u8) -> bool {
        let alive = |id| super::live_unit(b, id).is_some_and(|u| u.side == side);
        let mut changed = false;
        if let Some(active) = &mut self.active {
            self.assigned.retain(|&(id, row)| {
                if alive(id) {
                    return true;
                }
                active.force[row].count += 1;
                active.produced -= 1;
                changed = true;
                false
            });
        }
        if let Some(wing) = &mut self.support {
            changed |= wing.repair_roster(&alive);
        }
        self.deployed.retain_mut(|team| {
            if team.route.is_some() {
                return true;
            }
            team.ids.retain(|&id| alive(id));
            if !team.ids.is_empty() {
                return true;
            }
            self.total_teams = self.total_teams.saturating_sub(1);
            if team.defending {
                self.defense_teams = self.defense_teams.saturating_sub(1);
            }
            false
        });
        changed
    }

    /// True when the active team quota is filled enough to release an attack order.
    pub(super) fn team_ready_to_attack(&self, living_combat: u32) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.base_defense {
            return false;
        }
        let desired = active.desired.max(1);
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
        self.assigned.clear();
        if let Some(wing) = self.support.take() {
            self.retire(wing.defending);
        }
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
        if self.defaults_ready || !self.triggers.is_empty() {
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
            desired: DEFAULT_ASSAULT_INF + DEFAULT_ASSAULT_VEH,
            ..TriggerDef::default()
        };
        assault.force.push(
            ForceMember {
                class: 0,
                count: DEFAULT_ASSAULT_INF,
                cost: inf_cost,
                ..ForceMember::default()
            }
            .with_type(inf_id),
        );
        assault.force.push(
            ForceMember {
                class: 1,
                count: DEFAULT_ASSAULT_VEH,
                cost: veh_cost,
                ..ForceMember::default()
            }
            .with_type(veh_id),
        );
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
        if members.is_empty() {
            return false;
        }
        let cmp = match cmp {
            Some((operand, ty)) => match Comparator::from_i32(ty) {
                Some(c) => Some((c, operand)),
                None => return false,
            },
            None => None,
        };
        let slot = self.triggers.len();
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
        def.object = object.map(Into::into);
        let mut desired = 0u32;
        for m in members {
            def.force.push(m.clone());
            desired = desired.saturating_add(m.count);
        }
        def.desired = desired.max(1);
        self.push_trigger(def);
        true
    }

    fn push_trigger(&mut self, def: TriggerDef) {
        self.weights.push(WeightRecord {
            weight: def.weight_current,
            attempts: 0,
            successes: 0,
        });
        self.triggers.push(def);
    }

    /// Resolve stable definitions once. The rules table retains its original
    /// row numbers even when this seat cannot own a particular team.
    pub(super) fn bind_teams(&mut self, rules: &super::Rules, country: Option<&str>, level: u8) {
        if self.defaults_ready
            || !self.triggers.is_empty()
            || (!rules.has_skirmish_teams && rules.ai_plan.is_none())
        {
            return;
        }
        self.authored = true;
        self.defaults_ready = true;
        let mut types = std::collections::BTreeMap::new();
        for (row, team) in rules.skirmish_teams.iter().enumerate() {
            if rules.ai_plan.as_ref().is_some_and(|p| {
                (!p.programs.teams.is_empty() || team.script.is_some())
                    && p.programs
                        .team(&team.primary_team)
                        .and_then(|i| p.programs.teams[i].script)
                        .is_none()
            }) {
                continue;
            }
            if !team.enabled || !team.skirmish || team.max == 0 {
                continue;
            }
            if !team.owner.eq_ignore_ascii_case("<all>")
                && !country.is_some_and(|name| name.eq_ignore_ascii_case(&team.owner))
            {
                continue;
            }
            if !team.house.is_empty()
                && !team.house.eq_ignore_ascii_case("<all>")
                && !country.is_some_and(|name| name.eq_ignore_ascii_case(&team.house))
            {
                continue;
            }
            let Some(kind) = ConditionKind::from_i32(team.condition) else {
                continue;
            };
            let [easy, medium, hard] = team.difficulties;
            if !match level {
                1 => easy,
                3 => hard,
                _ => medium,
            } {
                continue;
            }
            let mut members = Vec::with_capacity(team.members.len());
            for m in &team.members {
                let Some(techno) = m.index.and_then(|i| rules.get_by_index(i)) else {
                    break;
                };
                let count = m.count;
                if count == 0
                    || techno.kind == super::KIND_BUILDING
                    || !rules.available_to_country(techno, country)
                {
                    break;
                }
                members.push(
                    ForceMember {
                        class: super::production::recruit_class(rules, techno),
                        count,
                        cost: techno.cost,
                        ..ForceMember::default()
                    }
                    .with_type(&m.type_id),
                );
            }
            if members.len() != team.members.len() {
                continue;
            }
            let cmp = matches!(
                kind,
                ConditionKind::EnemyOwns
                    | ConditionKind::HouseOwns
                    | ConditionKind::NeutralOwns
                    | ConditionKind::EnemyCashExceeds
            )
            .then_some((team.operand, team.comparator));
            if self.push_member_trigger(
                kind,
                cmp,
                team.object.as_deref(),
                team.weight_current,
                team.weight_min,
                team.weight_max,
                team.side_index,
                team.base_defense || team.team_base_defense,
                (easy, medium, hard),
                &members,
            ) {
                let def = self.triggers.last_mut().expect("newly installed trigger");
                def.rule = Some(row);
                def.team = rules
                    .ai_plan
                    .as_ref()
                    .and_then(|p| p.programs.team(&team.primary_team))
                    .unwrap_or_else(|| {
                        *types
                            .entry(team.primary_team.to_ascii_lowercase())
                            .or_insert(row)
                    });
            }
        }
    }

    pub(super) fn due(&self, tick: u32) -> bool {
        self.armed && !self.triggers.is_empty() && self.active.is_none() && tick >= self.next_tick
    }

    /// Evaluate due triggers; start a recruit when selected and no active request.
    /// Returns the pick when a new team starts (caller feeds SquadProduction).
    #[cfg(test)]
    pub(super) fn tick(
        &mut self,
        tick: u32,
        level: u8,
        obs: TriggerObs,
        enemy_present: bool,
        draw_ratio: u32,
    ) -> Option<TeamPick> {
        let mut battle = super::Battle::new(1, 1, vec![], vec![false]);
        self.tick_observed(
            &mut battle,
            tick,
            level,
            obs,
            enemy_present,
            draw_ratio,
            |_, _, _, _| true,
        )
    }

    pub(super) fn tick_observed(
        &mut self,
        battle: &mut super::Battle,
        tick: u32,
        level: u8,
        obs: TriggerObs,
        enemy_present: bool,
        draw_ratio: u32,
        mut observe: impl FnMut(usize, usize, &mut TriggerObs, &super::Battle) -> bool,
    ) -> Option<TeamPick> {
        if !self.armed || self.triggers.is_empty() {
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
        let has_defense_row = self.triggers.iter().any(|t| {
            t.enabled
                && t.base_defense
                && side_matches(t.side_index, obs.country_side)
                && diff_allows(t, level)
        });
        let needs_defense = self.use_min_defense
            && has_defense_row
            && (!enemy_present || team_defense < self.min_defense[row]);
        let defense_full = team_defense >= self.max_defense[row];

        self.eligible.clear();
        for i in 0..self.triggers.len() {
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
            } else if needs_defense && !enemy_present {
                continue;
            }
            let mut snapshot = obs;
            if let Some(row) = t.rule {
                let live = self.deployed.iter().filter(|d| d.team == t.team).count()
                    + usize::from(
                        self.support
                            .as_ref()
                            .is_some_and(|wing| wing.team == t.team),
                    );
                if !observe(row, live, &mut snapshot, battle) {
                    continue;
                }
            }
            if !self.condition_met(t, &snapshot, enemy_present) {
                continue;
            }
            self.eligible.push(i);
        }

        // Prefer a viable defense team. Missing technology or a destroyed
        // factory must not make every other legal team unreachable.
        if needs_defense && self.eligible.iter().any(|&i| self.triggers[i].base_defense) {
            self.eligible.retain(|&i| self.triggers[i].base_defense);
        }
        let sel = self.select_weighted(battle)?;
        let trigger = &self.triggers[sel];
        // Resolve index-only rows once so factory selection and completion
        // both use the same concrete type throughout this recruitment.
        let mut force = trigger.force.clone();
        for (index, member) in force.iter_mut().enumerate() {
            if member.type_id().is_none() {
                let (inf, veh) = super::army_types(obs.country_side);
                member.type_name = Some(if index == 0 { inf } else { veh }.into());
            }
        }
        self.active = Some(ActiveRecruit {
            trigger_slot: trigger.slot,
            created_tick: tick,
            base_defense: trigger.base_defense,
            desired: trigger.desired.max(1),
            force,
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

    /// Emit remaining demand using stable row indices, even when an earlier
    /// member has already finished.
    pub(super) fn emit_needs(&self, offer: &mut dyn FnMut(TeamNeed)) {
        let mut offset = 0usize;
        let mut emit = |members: &[ForceMember], created_tick| {
            for member in members {
                let index = offset;
                offset += 1;
                if member.count > 0 {
                    offer(TeamNeed {
                        index,
                        count: i32::try_from(member.count).unwrap_or(i32::MAX),
                        created_tick,
                        class: member.class,
                        cost: member.cost,
                        type_name: member.type_name.clone(),
                    });
                }
            }
        };
        if let Some(active) = &self.active {
            emit(&active.force, active.created_tick);
        }
        if let Some(wing) = &self.support {
            emit(&wing.force, wing.created_tick);
        }
    }

    /// Record team outcome and clear active when finished or failed.
    pub(super) fn record_outcome(&mut self, succeeded: bool) {
        let Some(active) = self.active.take() else {
            return;
        };
        let slot = active.trigger_slot;
        if self.authored && succeeded && !self.assigned.is_empty() {
            self.deployed.push(Formation {
                route: None,
                team: self.triggers[slot].team,
                defending: active.base_defense,
                ids: self.assigned.iter().map(|&(id, _)| id).collect(),
            });
        } else if !active.base_defense || !succeeded {
            self.total_teams = self.total_teams.saturating_sub(1);
            if active.base_defense {
                self.defense_teams = self.defense_teams.saturating_sub(1);
            }
        }
        self.assigned.clear();
        self.update_weight(slot, succeeded);
    }

    fn update_weight(&mut self, slot: usize, succeeded: bool) {
        let Some(def) = self.triggers.get(slot) else {
            return;
        };
        let record = &mut self.weights[slot];
        let track = record.successes as i32 - (record.attempts as i32) / 2;
        let delta = if succeeded {
            self.success_delta.saturating_add(track.max(0))
        } else {
            self.failure_delta
                .saturating_add(track.saturating_mul(self.track_coeff).min(0))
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

    fn select_weighted(&self, battle: &mut super::Battle) -> Option<usize> {
        let n = self.eligible.len();
        if n == 0 {
            return None;
        }
        let mut priority = false;
        let mut total: i64 = 0;
        for &ei in self.eligible[..n].iter() {
            let w = self.weights[ei].weight;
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
            let w = self.weights[ei].weight;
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
        let mut roll = if let Ok(end) = u32::try_from(band_total) {
            i64::from(battle.next_ai_choice(1..=end))
        } else {
            let sample = i128::from(battle.next_ai_choice(0..=u32::MAX));
            1 + ((sample * i128::from(band_total)) >> 32) as i64
        };
        for &ei in self.eligible[..n].iter() {
            let w = self.weights[ei].weight;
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
                return Some(ei);
            }
        }
        self.eligible.last().copied()
    }

    pub(super) fn ratio_roll(&self, b: &mut super::Battle) -> u32 {
        if self.ratio >= 100 {
            1
        } else {
            b.next_ai_choice(1..=100)
        }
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
    use crate::battle::{BattleResponse, BattleSession};
    use crate::rules::{Rules, Sections};

    #[test]
    fn skirmish_start_binds_seat_difficulty_and_staggers_only_first_team_check() {
        let mut session = BattleSession::new();
        let request = serde_json::json!({
            "op": "start", "profileId": "yuri", "width": 24, "height": 18, "blocked": [],
            "skirmishAi": true,
            "skirmishSeats": [
                {"side": 0, "team": 0, "cpu": 0},
                {"side": 4, "team": 0, "cpu": 3},
                {"side": 7, "team": 0, "cpu": 2},
                {"side": 9, "team": 0, "cpu": 1}
            ],
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 1,  "y": 1,  "hp": 800},
                {"id": 2, "side": 4, "kind": 2, "x": 16, "y": 1,  "hp": 800},
                {"id": 3, "side": 7, "kind": 2, "x": 1,  "y": 10, "hp": 800},
                {"id": 4, "side": 9, "kind": 2, "x": 16, "y": 10, "hp": 800}
            ],
            "rules": {
                "General": [
                    ["TeamDelays","2000,2500,3500"], ["AIHateDelays","15,37,83"],
                    ["FillEarliestTeamProbability","95,55,5"],
                    ["AITriggerSuccessWeightDelta","20"], ["AITriggerFailureWeightDelta","-50"],
                    ["AITriggerTrackRecordCoefficient","1"], ["UseMinDefenseRule","yes"]
                ]
            }
        });
        let state = session.handle(&serde_json::to_vec(&request).unwrap());
        assert!(matches!(state, BattleResponse::State { .. }));
        let b = session.battle.as_mut().unwrap();
        let rules = session.rules.as_ref().unwrap();
        let meta = &session.unit_meta;
        assert_eq!(session.opponents.len(), 3);
        for (op, (side, level, first, interval, hate, fill)) in session.opponents.iter_mut().zip([
            (4, 3, 2175, 2000, 15, 95),
            (7, 2, 2850, 2500, 37, 55),
            (9, 1, 4025, 3500, 83, 5),
        ]) {
            assert_eq!((op.side(), op.level), (side, level));
            assert_eq!(op.kit.fill_earliest_percent(level), fill);
            op.threat.set_next_strategy_tick(hate - 1);
            op.threat.advance(b, side, level, hate - 1, 3, true);
            assert_eq!(op.threat.enemy(), None);
            op.threat.set_next_strategy_tick(hate);
            op.threat.advance(b, side, level, hate, 3, true);
            assert_eq!(op.threat.enemy(), Some(0));

            op.ai_clock = first - 1;
            op.advance_triggers(b, rules, meta);
            assert_eq!(op.triggers.next_tick, first);
            assert!(op.triggers.active.is_none());
            op.bind_rules(rules);
            op.ai_clock = first;
            op.advance_triggers(b, rules, meta);
            assert!(op.triggers.active.is_some());
            assert_eq!(op.triggers.next_tick, first + interval);
            op.triggers.record_outcome(true);
            assert_eq!(op.triggers.weights[0].weight, 90);
            op.bind_rules(rules);
            op.ai_clock = first + interval - 1;
            op.advance_triggers(b, rules, meta);
            assert!(op.triggers.active.is_none());
            op.ai_clock += 1;
            op.advance_triggers(b, rules, meta);
            assert!(op.triggers.active.is_some());
            op.triggers.record_outcome(false);
            assert_eq!(op.triggers.weights[0].weight, 40);
        }
    }

    #[test]
    fn sparse_team_parameters_override_only_present_difficulty_rows() {
        let rules = Rules::new(&Sections::from([(
            "General".into(),
            vec![
                ("TeamDelays".into(), "0,,7".into()),
                ("AIHateDelays".into(), "0".into()),
                ("TotalAITeamCap".into(), "4,0".into()),
                ("MinimumAIDefensiveTeams".into(), "2,3,0".into()),
                ("MaximumAIDefensiveTeams".into(), "4,6,0".into()),
                ("UseMinDefenseRule".into(), "no".into()),
            ],
        )]));
        let mut op = super::super::Opponent::new(1000);
        op.bind_rules(&rules);
        assert_eq!(op.kit.hate_delays, [0, 50, 70]);
        assert_eq!(op.triggers.team_delays, [1, 60, 7]);
        assert_eq!(op.triggers.total_cap, [4, 0, 30]);
        assert_eq!(op.triggers.min_defense, [2, 3, 0]);
        assert_eq!(op.triggers.max_defense, [4, 6, 0]);
        assert!(!op.triggers.use_min_defense);
        op.triggers.ensure_default_assault("A", "B", 50, 100, 0);
        assert!(
            op.triggers
                .tick(0, 2, TriggerObs::default(), true, 1)
                .is_none()
        );
        assert_eq!(op.triggers.next_tick, 60, "a zero cap excludes recruitment");
    }

    #[test]
    fn missing_team_delay_preserves_immediate_legacy_recruitment() {
        let mut b = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        let rules = Rules::new(&Sections::new());
        for (level, interval) in [(3, 45), (2, 60), (1, 90)] {
            let mut op = super::super::Opponent::for_side(1000, 1, level);
            op.bind_rules(&rules);
            op.advance_triggers(&mut b, &rules, &Default::default());
            assert!(op.triggers.active.is_some());
            assert_eq!(op.triggers.next_tick, interval);
            assert_eq!(op.kit.hate_delays, [30, 50, 70]);
            assert_eq!(op.kit.fill_earliest, [10, 20, 40]);
            assert_eq!(op.triggers.total_cap, DEFAULT_TOTAL_CAP);
        }
    }

    #[test]
    fn default_assault_emits_needs_and_releases() {
        let mut eng = TriggerEngine::default();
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
        for id in ["HTNK", "E1", "htnk", "E1", "E1"] {
            eng.note_mobile_exit(id, false);
        }
        assert!(eng.team_ready_to_attack(5));
        eng.emit_needs(&mut |_| panic!("completed request still has unfilled slots"));
        eng.record_outcome(true);
        assert!(eng.active.is_none());
        assert!(eng.tick(eng.next_tick, 2, obs, true, 1).is_some());
        let mut fresh = 0;
        eng.emit_needs(&mut |need| fresh += need.count);
        assert_eq!(fresh, 5, "the next request still has the original roster");
    }

    #[test]
    fn large_recruitment_counts_stay_compact_and_debit_once() {
        let mut engine = TriggerEngine::default();
        let member = ForceMember {
            count: 70_000,
            cost: 100,
            ..ForceMember::default()
        }
        .with_type("E1");
        assert!(engine.push_member_trigger(
            ConditionKind::None,
            None,
            None,
            50,
            10,
            100,
            0,
            false,
            (true, true, true),
            &[member],
        ));
        let pick = engine.tick(0, 2, TriggerObs::default(), true, 1).unwrap();
        assert_eq!(pick.desired, 70_000);
        engine.note_mobile_exit("E1", false);
        let mut remaining = Vec::new();
        engine.emit_needs(&mut |need| remaining.push(need.count));
        assert_eq!(remaining, [69_999]);
    }

    #[test]
    fn recruitment_matches_exact_types_and_consumes_duplicate_rows_once() {
        let mut eng = TriggerEngine::default();
        let infantry = ForceMember {
            count: 1,
            cost: 200,
            ..ForceMember::default()
        };
        assert!(eng.push_member_trigger(
            ConditionKind::None,
            None,
            None,
            50,
            10,
            100,
            0,
            false,
            (true, true, true),
            &[
                infantry.clone(),
                infantry.clone().with_type("B"),
                infantry.with_type("E1")
            ],
        ));
        assert!(eng.tick(0, 2, TriggerObs::default(), true, 1).is_some());
        eng.note_mobile_exit("B", true);
        eng.note_mobile_exit("unrelated", false);
        assert_eq!(eng.active_produced(), 0);
        eng.note_mobile_exit("b", false);
        eng.note_mobile_exit("B", false);
        eng.note_mobile_exit("e1", false);
        assert_eq!(eng.active_produced(), 2);
        assert!(!eng.team_ready_to_attack(10));
        let mut remaining = Vec::new();
        eng.emit_needs(&mut |need| remaining.push((need.index, need.count)));
        assert_eq!(remaining, [(2, 1)]);
        eng.note_mobile_exit("E1", false);
        assert!(eng.team_ready_to_attack(3));
    }

    #[test]
    fn condition_enemy_cash_gates_selection() {
        let mut eng = TriggerEngine::default();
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
        let mut eng = TriggerEngine::default();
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

#[cfg(test)]
mod supplied;
