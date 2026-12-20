//! Bounded CreateTeam / DestroyTeam recruiter for campaign missions.
//! Recruits living non-building map units by TeamType House + TaskForce counts;
//! never spawns. Script launch goes through `scripts::Teams::{start,attach}`.
//!
//! Also hosts [`house_ai::HouseAi`]: AITriggersBegin switches, condition/weight
//! picks, and CreateTeam intents run at the top of [`Recruiter::run`].

use std::collections::{HashMap, HashSet, VecDeque};

use rera21_sim::battle::{Battle, KIND_BASE};

use super::Sections;
use super::scripts::Teams;

#[path = "house_ai.rs"]
mod house_ai;

pub(crate) use house_ai::{AiDifficulty, HouseObs};
pub(super) use house_ai::{HouseAi, TeamPick};

const ACT_CREATE_TEAM: u32 = 4;
const ACT_DESTROY_TEAM: u32 = 5;

#[derive(Clone)]
struct TaskEntry {
    /// Index into `Recruiter::type_index` values (normalized name).
    type_idx: u32,
    count: u16,
}

#[derive(Clone)]
struct TeamSpec {
    house: String,
    /// Population slot from `house_pop_index` (resolved each run; `usize::MAX` = unknown).
    house_slot: usize,
    task_force: Vec<TaskEntry>,
    full: bool,
    /// Authored Max; `<= 0` behaves as capacity 1 for deferred creates.
    max: i32,
    recruiter: bool,
    base_defense: bool,
    /// TeamType.Autocreate=yes — factory/recruit path after action 13.
    autocreate: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Assemble before any script instance exists.
    Forming,
    /// Keep filling an already-started Recruiter instance.
    Augment { group: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Waiting,
    Request,
}

struct Request {
    team_key: String,
    pending: Vec<u32>,
    /// Remaining TaskForce slots by type index.
    remaining: Vec<(u32, u16)>,
    mode: Mode,
    /// Birth sequence for TotalAITeamCap defense eviction age.
    born_seq: u32,
}

/// Pending CreateTeam / DestroyTeam scheduler over existing battle units.
pub(super) struct Recruiter {
    teams: HashMap<String, TeamSpec>,
    /// Living unit id → interned type name index (filled by `observe`).
    unit_types: HashMap<u32, u32>,
    /// Normalized type name → dense index (never shrinks).
    type_index: HashMap<String, u32>,
    /// Dense index → normalized type name (for House AI ownership counts).
    type_names: Vec<String>,
    /// Reserved unit → owning request index into `requests`.
    reserved: HashMap<u32, usize>,
    requests: Vec<Request>,
    /// CreateTeam intents waiting for Max capacity (FIFO).
    waiting: VecDeque<String>,
    /// Parallel birth seq for `waiting` (same length; capacity reused).
    waiting_born: VecDeque<u32>,
    /// DestroyTeam team keys to apply on `run` (deduped per queue).
    cancels: Vec<String>,
    scratch_ids: Vec<u32>,
    /// Campaign AITrigger engine (switches / conditions / weights / picks).
    ai: HouseAi,
    /// Stable house keys for AI enemy walk (capacity reused).
    house_order: Vec<String>,
    /// Parallel pop slots for `house_order` (stable numeric keys).
    house_slots: Vec<usize>,
    /// Scratch counts for (house_slot, type_idx) → living units.
    type_count_scratch: HashMap<(usize, u32), u32>,
    /// One-pass team totals / defense by house_slot (capacity reused).
    team_total_scratch: Vec<u32>,
    team_defense_scratch: Vec<u32>,
    /// Reused pick / autocreate buffers (capacity preserved).
    scratch_picks: Vec<u32>,
    scratch_queue: Vec<String>,
    /// Aggregated missing TaskForce `(type_idx, count)` for production houses.
    production_needs: Vec<(u32, u16)>,
    /// Scratch map while rebuilding [`Self::production_needs`].
    production_need_scratch: HashMap<u32, u16>,
    /// Ordered fill rows `(house_slot, type_idx, count)` — house_order × request order.
    production_rows: Vec<(u32, u32, u16)>,
    /// Scratch under-construction counts keyed by type_idx (deducted from needs).
    under_scratch: HashMap<u32, u16>,
    /// AI picks from the latest `run` (diagnostics / upper-layer sync).
    last_picks: Vec<TeamPick>,
    /// Last tick that ran the Autocreate sweep (`u32::MAX` = never).
    last_autocreate: u32,
    /// Monotonic birth sequence for waiting / requests / script groups.
    born_seq: u32,
}

impl Recruiter {
    pub(super) fn new(sections: &Sections) -> Self {
        Self::with_rules(sections, None)
    }

    /// Same as [`Self::new`], merging rules-file `[AITriggerTypes]` / `[General]`.
    pub(super) fn with_rules(sections: &Sections, rule_sections: Option<&Sections>) -> Self {
        let index = SectionIndex::new(sections);
        let mut type_index = HashMap::new();
        let mut type_names = Vec::new();
        let mut task_forces = HashMap::new();
        if let Some(list) = index.get("TaskForces") {
            for (_, id) in list {
                let id = id.trim();
                if id.is_empty() || is_none(id) {
                    continue;
                }
                let key = normalize(id);
                if task_forces.contains_key(&key) {
                    continue;
                }
                if let Some(entries) =
                    read_task_force(&index, id, &mut type_index, &mut type_names)
                {
                    task_forces.insert(key, entries);
                }
            }
        }

        // House AI loads triggers next so condition objects share this type_index.
        let ai = HouseAi::new(sections, rule_sections, &mut type_index, &mut type_names);

        let mut teams = HashMap::new();
        if let Some(list) = index.get("TeamTypes") {
            for (_, id) in list {
                let id = id.trim();
                if id.is_empty() || is_none(id) {
                    continue;
                }
                let key = normalize(id);
                if teams.contains_key(&key) {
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
                let Some(tf_raw) = entry(entries, "TaskForce")
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !is_none(s))
                else {
                    continue;
                };
                let tf_key = normalize(tf_raw);
                let Some(task_force) = task_forces.get(&tf_key).cloned() else {
                    continue;
                };
                if task_force.is_empty() {
                    continue;
                }
                let full = entry(entries, "Full").map(parse_bool_flag).unwrap_or(false);
                let max = entry(entries, "Max").and_then(parse_i32).unwrap_or(-1);
                let recruiter = entry(entries, "Recruiter")
                    .map(parse_bool_flag)
                    .unwrap_or(false);
                let base_defense = entry(entries, "IsBaseDefense")
                    .map(parse_bool_flag)
                    .unwrap_or(false);
                let autocreate = entry(entries, "Autocreate")
                    .map(parse_bool_flag)
                    .unwrap_or(false);
                teams.insert(
                    key,
                    TeamSpec {
                        house,
                        house_slot: usize::MAX,
                        task_force,
                        full,
                        max,
                        recruiter,
                        base_defense,
                        autocreate,
                    },
                );
            }
        }

        Self {
            teams,
            unit_types: HashMap::new(),
            type_index,
            type_names,
            reserved: HashMap::new(),
            requests: Vec::new(),
            waiting: VecDeque::new(),
            waiting_born: VecDeque::new(),
            cancels: Vec::new(),
            scratch_ids: Vec::new(),
            ai,
            house_order: Vec::new(),
            house_slots: Vec::new(),
            type_count_scratch: HashMap::new(),
            team_total_scratch: Vec::new(),
            team_defense_scratch: Vec::new(),
            scratch_picks: Vec::new(),
            scratch_queue: Vec::new(),
            production_needs: Vec::new(),
            production_need_scratch: HashMap::new(),
            production_rows: Vec::new(),
            under_scratch: HashMap::new(),
            last_picks: Vec::new(),
            last_autocreate: u32::MAX,
            born_seq: 0,
        }
    }

    // --- House AI control surface (Mission actions / battle loop wire these) ---

    pub(super) fn ai_mut(&mut self) -> &mut HouseAi {
        &mut self.ai
    }

    pub(super) fn ai(&self) -> &HouseAi {
        &self.ai
    }

    /// Normalized type id for a living observed unit, when known.
    pub(super) fn type_name_of(&self, id: u32) -> Option<&str> {
        let &idx = self.unit_types.get(&id)?;
        self.type_names.get(idx as usize).map(String::as_str)
    }

    pub(super) fn set_ai_triggers(&mut self, house: &str, enabled: bool) {
        self.ai.set_ai_triggers(house, enabled);
    }

    pub(super) fn set_ai_ratio(&mut self, house: &str, ratio: i32) {
        self.ai.set_ai_ratio(house, ratio);
    }

    pub(super) fn set_preferred_target(&mut self, house: &str, target_type: i32) {
        self.ai.set_preferred_target(house, target_type);
    }

    pub(super) fn set_preferred_cell(&mut self, house: &str, cell: Option<u32>) {
        self.ai.set_preferred_cell(house, cell);
    }

    pub(super) fn make_ally(&mut self, a: &str, b: &str) {
        self.ai.make_ally(a, b);
    }

    pub(super) fn make_enemy(&mut self, a: &str, b: &str) {
        self.ai.make_enemy(a, b);
    }

    pub(super) fn set_production(&mut self, house: &str, on: bool) {
        self.ai.set_production(house, on);
    }

    pub(super) fn set_autocreate(&mut self, house: &str, on: bool) {
        self.ai.set_autocreate(house, on);
    }

    pub(super) fn set_ai_difficulty(&mut self, diff: AiDifficulty) {
        self.ai.set_difficulty(diff);
    }

    pub(super) fn configure_ai_general(&mut self, sections: &Sections) {
        self.ai.configure_general(sections);
    }

    pub(super) fn observe_ai_house(&mut self, house: &str, obs: HouseObs) {
        self.ai.observe_house(house, obs);
    }

    pub(super) fn record_team_outcome(&mut self, team_id: &str, succeeded: bool) {
        self.ai.record_team_outcome(team_id, succeeded);
    }

    /// Last AI CreateTeam picks from the most recent [`Self::run`] (for diagnostics).
    pub(super) fn last_ai_picks(&self) -> &[TeamPick] {
        &self.last_picks
    }

    /// Stable unique house keys (by pop slot) from the latest order refresh.
    pub(super) fn house_order_keys(&self) -> &[String] {
        &self.house_order
    }

    /// Parallel pop slots for [`Self::house_order_keys`].
    pub(super) fn house_order_slots(&self) -> &[usize] {
        &self.house_slots
    }

    /// Missing TaskForce type slots for houses with BeginProduction / action-3 latch.
    /// `(type_idx, count)` sorted by type index — factory maps names via [`Self::type_name`].
    pub(super) fn production_needs(&self) -> &[(u32, u16)] {
        &self.production_needs
    }

    /// House-ordered fill rows after the last [`Self::run`] (slot, type_idx, count).
    pub(super) fn production_rows(&self) -> &[(u32, u32, u16)] {
        &self.production_rows
    }

    /// Interned type name for a dense index from [`Self::production_needs`].
    pub(super) fn type_name(&self, type_idx: u32) -> Option<&str> {
        self.type_names.get(type_idx as usize).map(String::as_str)
    }

    pub(super) fn queue(&mut self, kind: u32, team_id: &str) {
        let key = normalize(team_id);
        if key.is_empty() || is_none(team_id) {
            return;
        }
        match kind {
            ACT_CREATE_TEAM => {
                if !self.teams.contains_key(&key) {
                    return;
                }
                if self.waiting.iter().any(|k| k == &key) {
                    return;
                }
                let born = self.next_born_seq();
                self.waiting.push_back(key);
                self.waiting_born.push_back(born);
            }
            ACT_DESTROY_TEAM if !self.cancels.iter().any(|k| k == &key) => {
                self.cancels.push(key);
            }
            _ => {}
        }
    }

    fn next_born_seq(&mut self) -> u32 {
        self.born_seq = self.born_seq.saturating_add(1);
        if self.born_seq == 0 {
            self.born_seq = 1;
        }
        self.born_seq
    }

    fn pop_waiting_front(&mut self) -> Option<String> {
        let key = self.waiting.pop_front()?;
        let _ = self.waiting_born.pop_front();
        Some(key)
    }

    /// Refresh unit type names. Only resolves ids not already cached; drops dead ids.
    /// Limbo passengers stay cached — boarding is not death.
    pub(super) fn observe<'a>(
        &mut self,
        battle: &Battle,
        resolve: impl Fn(u32) -> Option<(&'a str, bool)>,
    ) {
        self.scratch_ids.clear();
        for unit in battle.units() {
            if unit.hp > 0 {
                self.scratch_ids.push(unit.id);
            }
        }
        for (_, unit) in battle.passengers() {
            if unit.hp > 0 {
                self.scratch_ids.push(unit.id);
            }
        }
        self.scratch_ids.sort_unstable();
        self.scratch_ids.dedup();
        self.unit_types
            .retain(|id, _| self.scratch_ids.binary_search(id).is_ok());
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            if self.unit_types.contains_key(&id) {
                continue;
            }
            let Some((name, _)) = resolve(id) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || is_none(name) {
                continue;
            }
            if let Some(idx) = self.intern_type(name) {
                self.unit_types.insert(id, idx);
            }
        }
    }

    pub(super) fn detach(&mut self, ids: &[u32]) {
        for &id in ids {
            let Some(req_idx) = self.reserved.remove(&id) else {
                continue;
            };
            if let Some(req) = self.requests.get_mut(req_idx) {
                if let Some(pos) = req.pending.iter().position(|&u| u == id) {
                    req.pending.swap_remove(pos);
                }
                if let Some(&type_idx) = self.unit_types.get(&id) {
                    give_back_slot(&mut req.remaining, type_idx);
                }
            }
        }
        self.reindex_reserved();
    }

    pub(super) fn run(
        &mut self,
        battle: &mut Battle,
        scripted: &mut Teams,
        owner_by_unit: &HashMap<u32, usize>,
        house_pop_index: &HashMap<String, usize>,
        under_construction: &[(u32, u16)],
    ) {
        scripted.rebuild_active_counts();
        self.refresh_house_order(house_pop_index);
        self.run_after_house_order(battle, scripted, owner_by_unit, house_pop_index, under_construction);
    }

    /// Same as [`Self::run`] after the caller already refreshed house order
    /// (avoids per-tick double rebuild of `house_order` / TeamType slots).
    pub(super) fn run_after_house_order(
        &mut self,
        battle: &mut Battle,
        scripted: &mut Teams,
        owner_by_unit: &HashMap<u32, usize>,
        house_pop_index: &HashMap<String, usize>,
        under_construction: &[(u32, u16)],
    ) {
        self.feed_ai_type_counts(owner_by_unit, house_pop_index);
        self.run_house_ai(battle, scripted);
        self.run_autocreate(battle.tick_count(), scripted);
        self.apply_cancels(battle, scripted);
        self.prune_lost(battle, owner_by_unit, house_pop_index);
        self.promote_waiting(battle, scripted, owner_by_unit, house_pop_index);
        self.progress_requests(battle, scripted, owner_by_unit, house_pop_index);
        self.rebuild_production_needs(under_construction);
    }

    /// Replay campaign-control flags after the recruiter is rebuilt (`with_rules`).
    pub(super) fn resync_from_acts(
        &mut self,
        ai_triggers: &HashMap<String, bool>,
        ai_ratio: &HashMap<String, i32>,
        preferred_target: &HashMap<String, i32>,
        preferred_cell: &HashMap<String, u32>,
        production: &HashSet<String>,
        autocreate: &HashMap<String, bool>,
        alliances: &HashSet<(String, String)>,
        player_keys: &HashSet<String>,
        ally_keys: &HashSet<String>,
    ) {
        for (house, &on) in ai_triggers {
            self.set_ai_triggers(house, on);
        }
        for (house, &ratio) in ai_ratio {
            self.set_ai_ratio(house, ratio);
        }
        for (house, &ty) in preferred_target {
            self.set_preferred_target(house, ty);
        }
        for (house, &cell) in preferred_cell {
            self.set_preferred_cell(house, Some(cell));
        }
        for house in production {
            self.set_production(house, true);
        }
        for (house, &on) in autocreate {
            self.set_autocreate(house, on);
        }
        for (a, b) in alliances {
            self.make_ally(a, b);
        }
        for p in player_keys {
            for a in ally_keys {
                self.make_ally(p, a);
            }
        }
    }

    /// Refresh stable house_order / house_slots and TeamType→slot bindings.
    pub(super) fn refresh_house_order(&mut self, house_pop_index: &HashMap<String, usize>) {
        self.house_order.clear();
        self.house_slots.clear();
        // Stage into the live buffers (capacity reused), then sort + dedupe by slot.
        for (name, &slot) in house_pop_index {
            self.house_slots.push(slot);
            self.house_order.push(name.clone());
        }
        let n = self.house_order.len();
        for i in 0..n {
            let mut best = i;
            for j in (i + 1)..n {
                let ord = self.house_slots[j].cmp(&self.house_slots[best]).then_with(|| {
                    self.house_order[j].cmp(&self.house_order[best])
                });
                if ord == std::cmp::Ordering::Less {
                    best = j;
                }
            }
            if best != i {
                self.house_slots.swap(i, best);
                self.house_order.swap(i, best);
            }
        }
        // One name per population slot (first after slot/name sort).
        let mut write = 0usize;
        let mut last_slot = usize::MAX;
        for i in 0..n {
            let slot = self.house_slots[i];
            if slot == last_slot {
                continue;
            }
            last_slot = slot;
            if write != i {
                self.house_slots[write] = slot;
                self.house_order[write] = std::mem::take(&mut self.house_order[i]);
            }
            write += 1;
        }
        self.house_slots.truncate(write);
        self.house_order.truncate(write);
        // Resolve TeamType → house_slot once per run (House×TeamType numeric key).
        for spec in self.teams.values_mut() {
            spec.house_slot = house_pop_index
                .get(&spec.house)
                .copied()
                .unwrap_or(usize::MAX);
        }
    }

    fn feed_ai_type_counts(
        &mut self,
        owner_by_unit: &HashMap<u32, usize>,
        _house_pop_index: &HashMap<String, usize>,
    ) {
        // One pass over living typed units → (slot, type_idx) counts; no string keys.
        self.type_count_scratch.clear();
        for (&id, &type_idx) in &self.unit_types {
            let Some(&slot) = owner_by_unit.get(&id) else {
                continue;
            };
            *self.type_count_scratch.entry((slot, type_idx)).or_insert(0) += 1;
        }
        self.ai.clear_type_counts();
        for (&(slot, type_idx), &count) in &self.type_count_scratch {
            self.ai.note_type_count(slot as u32, type_idx, count);
        }
    }

    fn run_house_ai(&mut self, battle: &mut Battle, scripted: &mut Teams) {
        // One-pass merge over live data (dense active counts, requests, waiting).
        // Numeric indices only — no per-entry team_key clone into scratch.
        let max_slot = self.house_slots.iter().copied().max().unwrap_or(0);
        let n_slots = max_slot.saturating_add(1);
        if self.team_total_scratch.len() < n_slots {
            self.team_total_scratch.resize(n_slots, 0);
            self.team_defense_scratch.resize(n_slots, 0);
        } else {
            for v in &mut self.team_total_scratch[..n_slots] {
                *v = 0;
            }
            for v in &mut self.team_defense_scratch[..n_slots] {
                *v = 0;
            }
        }
        self.ai.clear_team_reserved();
        self.ai.clear_forced_defense_full();

        // A: dense TeamType index → active group counts (includes pure-script teams).
        let n_types = scripted.team_order().len().min(scripted.active_counts().len());
        for i in 0..n_types {
            let c = scripted.active_counts()[i];
            if c == 0 {
                continue;
            }
            self.accumulate_team_counts_at(i, c, n_slots, scripted);
        }
        // B: pending requests by index (borrow team_key in place).
        let n_req = self.requests.len();
        for i in 0..n_req {
            self.accumulate_named_team_counts_i(true, i, 1, n_slots);
        }
        // C: waiting queue by index.
        let n_wait = self.waiting.len();
        for i in 0..n_wait {
            self.accumulate_named_team_counts_i(false, i, 1, n_slots);
        }

        for (i, house) in self.house_order.iter().enumerate() {
            let slot = self.house_slots[i];
            let mut obs = self.ai.obs_snapshot(house);
            obs.team_total = self.team_total_scratch.get(slot).copied().unwrap_or(0);
            obs.team_defense = self.team_defense_scratch.get(slot).copied().unwrap_or(0);
            self.ai.observe_house(house, obs);
        }

        // TotalAITeamCap overflow: drop oldest defense team, free one slot, force defense_full.
        let total_cap = self.ai.total_team_cap();
        let n_houses = self.house_order.len();
        for i in 0..n_houses {
            let slot = self.house_slots[i];
            let total = self.team_total_scratch.get(slot).copied().unwrap_or(0);
            let defense = self.team_defense_scratch.get(slot).copied().unwrap_or(0);
            if total < total_cap || defense < total / 2 {
                continue;
            }
            let house = self.house_order[i].clone();
            if !self.remove_oldest_defense_team(&house, scripted, battle) {
                continue;
            }
            if slot < n_slots {
                self.team_total_scratch[slot] = self.team_total_scratch[slot].saturating_sub(1);
                self.team_defense_scratch[slot] =
                    self.team_defense_scratch[slot].saturating_sub(1);
            }
            self.ai.force_defense_full(&house);
            let mut obs = self.ai.obs_snapshot(&house);
            obs.team_total = self.team_total_scratch.get(slot).copied().unwrap_or(0);
            obs.team_defense = self.team_defense_scratch.get(slot).copied().unwrap_or(0);
            self.ai.observe_house(&house, obs);
        }

        let tick = battle.tick_count();
        // Pick into reusable last_picks via clear+extend (no intermediate Vec clone).
        // Weighted select consumes RNG in house_order sequence — unchanged.
        self.last_picks.clear();
        self.last_picks
            .extend_from_slice(self.ai.pick(tick, &self.house_order, &self.house_slots));
        // Index + clone team_id so queue can mutably borrow self without holding last_picks.
        for i in 0..self.last_picks.len() {
            let team_id = self.last_picks[i].team_id.clone();
            self.queue(ACT_CREATE_TEAM, &team_id);
        }
    }

    /// Fold active counts for dense script TeamType index `type_i` (recruit + pure-script).
    fn accumulate_team_counts_at(
        &mut self,
        type_i: usize,
        count: u32,
        n_slots: usize,
        scripted: &Teams,
    ) {
        if count == 0 {
            return;
        }
        let Some(team_key) = scripted.team_order().get(type_i) else {
            return;
        };
        if let Some(spec) = self.teams.get(team_key) {
            let slot = spec.house_slot;
            let defense = spec.base_defense;
            self.apply_count_to_slot(slot, defense, count, n_slots);
            self.ai.add_team_reserved(team_key, count);
            return;
        }
        // Pure-script TeamType: no TaskForce in recruiter; still consumes TotalAITeamCap.
        let Some((house, defense)) = self
            .ai
            .team_house_defense(team_key)
            .map(|(h, d)| (h.to_string(), d))
        else {
            return;
        };
        let slot = self.slot_of_house(&house);
        self.apply_count_to_slot(slot, defense, count, n_slots);
        self.ai.add_team_reserved(team_key, count);
    }

    /// Fold one request (`from_req`) or waiting entry by index — no key clone.
    fn accumulate_named_team_counts_i(
        &mut self,
        from_req: bool,
        index: usize,
        count: u32,
        n_slots: usize,
    ) {
        if count == 0 {
            return;
        }
        let team_key = if from_req {
            match self.requests.get(index) {
                Some(r) => r.team_key.as_str(),
                None => return,
            }
        } else {
            match self.waiting.get(index) {
                Some(k) => k.as_str(),
                None => return,
            }
        };
        let (slot, defense) = if let Some(spec) = self.teams.get(team_key) {
            (spec.house_slot, spec.base_defense)
        } else if let Some((house, defense)) = self
            .ai
            .team_house_defense(team_key)
            .map(|(h, d)| (h.to_string(), d))
        {
            (self.slot_of_house(&house), defense)
        } else {
            return;
        };
        self.apply_count_to_slot(slot, defense, count, n_slots);
        // Re-borrow key after slot write (disjoint from ai).
        let team_key = if from_req {
            self.requests[index].team_key.as_str()
        } else {
            self.waiting[index].as_str()
        };
        self.ai.add_team_reserved(team_key, count);
    }

    fn apply_count_to_slot(&mut self, slot: usize, defense: bool, count: u32, n_slots: usize) {
        if slot != usize::MAX && slot < n_slots {
            self.team_total_scratch[slot] = self.team_total_scratch[slot].saturating_add(count);
            if defense {
                self.team_defense_scratch[slot] =
                    self.team_defense_scratch[slot].saturating_add(count);
            }
        }
    }

    fn slot_of_house(&self, house: &str) -> usize {
        if let Some(i) = self.house_order.iter().position(|h| h == house) {
            return self.house_slots[i];
        }
        let key = normalize(house);
        self.house_order
            .iter()
            .position(|h| h == &key)
            .map(|i| self.house_slots[i])
            .unwrap_or(usize::MAX)
    }

    /// Drop the oldest IsBaseDefense team for `house` (pending or live).
    /// Pending removals record a failure weight; live release uses Success latch.
    fn remove_oldest_defense_team(
        &mut self,
        house: &str,
        scripted: &mut Teams,
        battle: &mut Battle,
    ) -> bool {
        let house_key = normalize(house);
        let mut best_pending: Option<(u32, PendingKind, usize, String)> = None;
        for (i, req) in self.requests.iter().enumerate() {
            if !matches!(req.mode, Mode::Forming) {
                continue;
            }
            let Some(spec) = self.teams.get(&req.team_key) else {
                continue;
            };
            if !spec.base_defense || spec.house != house_key {
                continue;
            }
            let cand = (req.born_seq, PendingKind::Request, i, req.team_key.clone());
            best_pending = Some(match best_pending {
                Some(prev) if prev.0 <= cand.0 => prev,
                _ => cand,
            });
        }
        for (i, key) in self.waiting.iter().enumerate() {
            let Some(spec) = self.teams.get(key) else {
                continue;
            };
            if !spec.base_defense || spec.house != house_key {
                continue;
            }
            let born = self.waiting_born.get(i).copied().unwrap_or(0);
            let cand = (born, PendingKind::Waiting, i, key.clone());
            best_pending = Some(match best_pending {
                Some(prev) if prev.0 <= cand.0 => prev,
                _ => cand,
            });
        }
        let active_info = scripted
            .oldest_live_group(|team| {
                if let Some(spec) = self.teams.get(team) {
                    return spec.base_defense && spec.house == house_key;
                }
                self.ai
                    .team_house_defense(team)
                    .is_some_and(|(h, d)| d && (h == house_key || normalize(h) == house_key))
            })
            .map(|(gid, born, team)| (gid, born, team.to_string()));

        match (active_info, best_pending) {
            (Some((gid, born_a, team)), Some((born_p, kind, idx, pteam))) => {
                if born_a <= born_p {
                    self.finish_defense_evict_active(gid, &team, scripted, battle)
                } else {
                    self.finish_defense_evict_pending(kind, idx, &pteam)
                }
            }
            (Some((gid, _, team)), None) => {
                self.finish_defense_evict_active(gid, &team, scripted, battle)
            }
            (None, Some((_, kind, idx, pteam))) => {
                self.finish_defense_evict_pending(kind, idx, &pteam)
            }
            (None, None) => false,
        }
    }

    fn finish_defense_evict_active(
        &mut self,
        gid: u32,
        team: &str,
        scripted: &mut Teams,
        battle: &mut Battle,
    ) -> bool {
        if !scripted.release_group(gid, battle) {
            return false;
        }
        self.ai.sub_team_reserved(team, 1);
        true
    }

    fn finish_defense_evict_pending(
        &mut self,
        kind: PendingKind,
        idx: usize,
        team: &str,
    ) -> bool {
        match kind {
            PendingKind::Waiting => {
                if idx >= self.waiting.len() {
                    return false;
                }
                self.waiting.remove(idx);
                if idx < self.waiting_born.len() {
                    self.waiting_born.remove(idx);
                }
            }
            PendingKind::Request => {
                if idx >= self.requests.len() {
                    return false;
                }
                self.remove_request(idx);
            }
        }
        self.ai.sub_team_reserved(team, 1);
        self.record_team_outcome(team, false);
        true
    }

    /// Rebuild missing TaskForce slots for houses with production latch on.
    /// Walks `house_order` then requests in queue order; deducts under-construction
    /// counts so factory enqueue does not double-book the same vacancy.
    fn rebuild_production_needs(&mut self, under_construction: &[(u32, u16)]) {
        self.production_rows.clear();
        self.production_need_scratch.clear();
        let n_houses = self.house_order.len();
        for hi in 0..n_houses {
            let house = self.house_order[hi].as_str();
            let house_slot = self.house_slots[hi] as u32;
            if !self.ai.production_active(house) {
                continue;
            }
            let want_slot = self.house_slots[hi];
            let n_req = self.requests.len();
            for ri in 0..n_req {
                let Some(spec) = self.teams.get(&self.requests[ri].team_key) else {
                    continue;
                };
                if spec.house_slot != want_slot {
                    continue;
                }
                for &(type_idx, c) in &self.requests[ri].remaining {
                    if c == 0 {
                        continue;
                    }
                    match self.production_rows.last_mut() {
                        Some((s, t, n)) if *s == house_slot && *t == type_idx => {
                            *n = n.saturating_add(c);
                        }
                        _ => self.production_rows.push((house_slot, type_idx, c)),
                    }
                }
            }
        }
        // Deduct under-construction in row order (FIFO across houses / requests).
        self.under_scratch.clear();
        for &(type_idx, c) in under_construction {
            if c == 0 {
                continue;
            }
            let slot = self.under_scratch.entry(type_idx).or_insert(0);
            *slot = slot.saturating_add(c);
        }
        if !self.under_scratch.is_empty() {
            let mut write = 0usize;
            for i in 0..self.production_rows.len() {
                let (house_slot, type_idx, mut count) = self.production_rows[i];
                if let Some(queued) = self.under_scratch.get_mut(&type_idx) {
                    let take = (*queued).min(count);
                    *queued = queued.saturating_sub(take);
                    count = count.saturating_sub(take);
                }
                if count == 0 {
                    continue;
                }
                self.production_rows[write] = (house_slot, type_idx, count);
                write += 1;
            }
            self.production_rows.truncate(write);
        }
        for &(_, type_idx, count) in &self.production_rows {
            let agg = self.production_need_scratch.entry(type_idx).or_insert(0);
            *agg = agg.saturating_add(count);
        }
        self.production_needs.clear();
        self.production_needs
            .extend(self.production_need_scratch.iter().map(|(&k, &v)| (k, v)));
        self.production_needs.sort_unstable_by_key(|&(t, _)| t);
    }

    /// Action 13 houses: every 90 ticks queue Autocreate=yes TeamTypes (recruit path).
    fn run_autocreate(&mut self, tick: u32, scripted: &Teams) {
        if tick == self.last_autocreate || tick % 90 != 0 {
            return;
        }
        self.last_autocreate = tick;
        self.scratch_queue.clear();
        for (team_key, spec) in &self.teams {
            if !spec.autocreate {
                continue;
            }
            if !self.ai.autocreate_active(&spec.house) {
                continue;
            }
            if !self.has_deferred_capacity(team_key, spec, scripted) {
                continue;
            }
            if self.waiting.iter().any(|k| k == team_key) {
                continue;
            }
            self.scratch_queue.push(team_key.clone());
        }
        self.scratch_queue.sort();
        let queued = std::mem::take(&mut self.scratch_queue);
        for team_key in &queued {
            self.queue(ACT_CREATE_TEAM, team_key);
        }
        self.scratch_queue = queued;
        self.scratch_queue.clear();
    }

    fn apply_cancels(&mut self, battle: &mut Battle, scripted: &mut Teams) {
        if self.cancels.is_empty() {
            return;
        }
        let cancels = std::mem::take(&mut self.cancels);
        for team_key in cancels {
            // Pending waiting/requests each register a failure; live groups report
            // via release_team (Success latch). Avoid double-counting instances.
            let pending_n = self.waiting.iter().filter(|k| *k == &team_key).count()
                + self
                    .requests
                    .iter()
                    .filter(|r| r.team_key == team_key)
                    .count();
            // Keep waiting_born aligned with waiting while dropping this TeamType.
            let mut wi = 0usize;
            while wi < self.waiting.len() {
                if self.waiting[wi] == team_key {
                    self.waiting.remove(wi);
                    if wi < self.waiting_born.len() {
                        self.waiting_born.remove(wi);
                    }
                } else {
                    wi = wi.saturating_add(1);
                }
            }
            self.scratch_ids.clear();
            for (idx, req) in self.requests.iter().enumerate() {
                if req.team_key == team_key {
                    self.scratch_ids.push(idx as u32);
                }
            }
            self.scratch_ids.sort_unstable();
            while let Some(idx) = self.scratch_ids.pop() {
                self.remove_request(idx as usize);
            }
            scripted.release_team(&team_key, battle);
            for _ in 0..pending_n {
                self.record_team_outcome(&team_key, false);
            }
        }
    }

    fn prune_lost(
        &mut self,
        battle: &Battle,
        owner_by_unit: &HashMap<u32, usize>,
        house_pop_index: &HashMap<String, usize>,
    ) {
        if self.reserved.is_empty() {
            return;
        }
        self.scratch_ids.clear();
        for (&id, &req_idx) in &self.reserved {
            // Limbo cargo leaves the roster but remains a living Team member.
            // Death and player/house takeover still release the slot.
            if !recruit_member_alive(battle, id) {
                self.scratch_ids.push(id);
                continue;
            }
            let Some(req) = self.requests.get(req_idx) else {
                self.scratch_ids.push(id);
                continue;
            };
            let Some(spec) = self.teams.get(&req.team_key) else {
                self.scratch_ids.push(id);
                continue;
            };
            let house_ok = house_pop_index
                .get(&spec.house)
                .copied()
                .zip(owner_by_unit.get(&id).copied())
                .is_some_and(|(want, got)| want == got);
            if !house_ok {
                self.scratch_ids.push(id);
            }
        }
        if self.scratch_ids.is_empty() {
            return;
        }
        let lost = std::mem::take(&mut self.scratch_ids);
        self.detach(&lost);
    }

    fn promote_waiting(
        &mut self,
        battle: &mut Battle,
        scripted: &mut Teams,
        owner_by_unit: &HashMap<u32, usize>,
        house_pop_index: &HashMap<String, usize>,
    ) {
        while let Some(team_key) = self.waiting.front().cloned() {
            let born_front = self.waiting_born.front().copied().unwrap_or(0);
            // Borrow fields without cloning the whole TeamSpec / task_force vec.
            let (house_key, full, recruiter, max) = {
                let Some(spec) = self.teams.get(&team_key) else {
                    let _ = self.pop_waiting_front();
                    continue;
                };
                (
                    spec.house.clone(),
                    spec.full,
                    spec.recruiter,
                    spec.max,
                )
            };
            let Some(&house_slot) = house_pop_index.get(&house_key) else {
                let _ = self.pop_waiting_front();
                continue;
            };

            let mut remaining = {
                let Some(spec) = self.teams.get(&team_key) else {
                    let _ = self.pop_waiting_front();
                    continue;
                };
                remaining_from_task_force(&spec.task_force)
            };
            // Take the reusable buffer so pick_candidates(&self, out) is disjoint.
            let mut picks = std::mem::take(&mut self.scratch_picks);
            picks.clear();
            self.pick_candidates(
                battle,
                scripted,
                owner_by_unit,
                house_slot,
                (&remaining, &[]),
                &mut picks,
            );
            apply_picks_to_remaining(&mut remaining, &picks, &self.unit_types);
            let complete = remaining.iter().all(|&(_, c)| c == 0);
            let can_start_now = complete || (!full && !picks.is_empty());

            if can_start_now {
                let _ = self.pop_waiting_front();
                if picks.is_empty() {
                    self.scratch_picks = picks;
                    continue;
                }
                let side = side_of_first(battle, &picks);
                let born = if born_front == 0 {
                    self.next_born_seq()
                } else {
                    born_front
                };
                let group = scripted.start_with_born(&team_key, side, born);
                for &id in &picks {
                    scripted.attach(group, id);
                }
                let keep_augment = !complete && recruiter && !full && group != 0;
                if keep_augment {
                    self.requests.push(Request {
                        team_key,
                        pending: Vec::new(),
                        remaining,
                        mode: Mode::Augment { group },
                        born_seq: born,
                    });
                }
                picks.clear();
                self.scratch_picks = picks;
                continue;
            }

            // Defer: occupy a Max pending slot, or wait at the front.
            let deferred_ok = {
                let active = scripted.active_count(&team_key);
                let pending = self
                    .requests
                    .iter()
                    .filter(|r| r.team_key == team_key)
                    .count();
                active.saturating_add(pending) < pending_cap(max)
            };
            if !deferred_ok {
                self.scratch_picks = picks;
                break;
            }
            let _ = self.pop_waiting_front();
            let req_idx = self.requests.len();
            // Copy ids into the request so scratch_picks keeps its capacity.
            let mut pending = Vec::with_capacity(picks.len());
            pending.extend_from_slice(&picks);
            for &id in &pending {
                self.reserved.insert(id, req_idx);
            }
            let born = if born_front == 0 {
                self.next_born_seq()
            } else {
                born_front
            };
            self.requests.push(Request {
                team_key,
                pending,
                remaining,
                mode: Mode::Forming,
                born_seq: born,
            });
            picks.clear();
            self.scratch_picks = picks;
        }
    }

    fn progress_requests(
        &mut self,
        battle: &mut Battle,
        scripted: &mut Teams,
        owner_by_unit: &HashMap<u32, usize>,
        house_pop_index: &HashMap<String, usize>,
    ) {
        let mut idx = 0usize;
        while idx < self.requests.len() {
            let team_key = self.requests[idx].team_key.clone();
            let (house_key, full, recruiter) = {
                let Some(spec) = self.teams.get(&team_key) else {
                    self.remove_request(idx);
                    continue;
                };
                (spec.house.clone(), spec.full, spec.recruiter)
            };
            let Some(&house_slot) = house_pop_index.get(&house_key) else {
                self.remove_request(idx);
                continue;
            };

            // Take the reusable buffer so pick_candidates(&self, out) is disjoint.
            let mut picks = std::mem::take(&mut self.scratch_picks);
            picks.clear();
            self.pick_candidates(
                battle,
                scripted,
                owner_by_unit,
                house_slot,
                (&self.requests[idx].remaining, &self.requests[idx].pending),
                &mut picks,
            );
            for i in 0..picks.len() {
                let id = picks[i];
                let Some(&type_idx) = self.unit_types.get(&id) else {
                    continue;
                };
                if !take_slot(&mut self.requests[idx].remaining, type_idx) {
                    continue;
                }
                self.reserved.insert(id, idx);
                self.requests[idx].pending.push(id);
            }
            picks.clear();
            self.scratch_picks = picks;

            let complete = self.requests[idx].remaining.iter().all(|&(_, c)| c == 0);
            let has_members = !self.requests[idx].pending.is_empty();
            let mode = self.requests[idx].mode;

            match mode {
                Mode::Forming => {
                    let start_now = complete || (has_members && !full);
                    if !start_now || !has_members {
                        idx = idx.saturating_add(1);
                        continue;
                    }
                    let members = std::mem::take(&mut self.requests[idx].pending);
                    for &id in &members {
                        self.reserved.remove(&id);
                    }
                    let side = side_of_first(battle, &members);
                    let born = self.requests[idx].born_seq;
                    let born = if born == 0 {
                        self.next_born_seq()
                    } else {
                        born
                    };
                    let group = scripted.start_with_born(&team_key, side, born);
                    for &id in &members {
                        scripted.attach(group, id);
                    }
                    let keep_augment = !complete && recruiter && !full && group != 0;
                    if keep_augment {
                        self.requests[idx].mode = Mode::Augment { group };
                        self.requests[idx].born_seq = born;
                        idx = idx.saturating_add(1);
                    } else {
                        self.remove_request(idx);
                        self.promote_waiting(battle, scripted, owner_by_unit, house_pop_index);
                    }
                }
                Mode::Augment { group } => {
                    if group == 0 || !scripted.group_alive(group) {
                        self.remove_request(idx);
                        self.promote_waiting(battle, scripted, owner_by_unit, house_pop_index);
                        continue;
                    }
                    let members = std::mem::take(&mut self.requests[idx].pending);
                    for &id in &members {
                        self.reserved.remove(&id);
                        scripted.attach(group, id);
                    }
                    if complete {
                        self.remove_request(idx);
                        self.promote_waiting(battle, scripted, owner_by_unit, house_pop_index);
                    } else {
                        idx = idx.saturating_add(1);
                    }
                }
            }
        }
    }

    /// Stable id order via `battle.units()` (sorted by id).
    fn pick_candidates(
        &self,
        battle: &Battle,
        scripted: &Teams,
        owner_by_unit: &HashMap<u32, usize>,
        house_slot: usize,
        slots: (&[(u32, u16)], &[u32]),
        out: &mut Vec<u32>,
    ) {
        let (remaining, already) = slots;
        let mut need: Vec<(u32, u16)> = remaining.iter().copied().filter(|&(_, c)| c > 0).collect();
        if need.is_empty() {
            return;
        }
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind == KIND_BASE {
                continue;
            }
            // Boarded units leave the roster; skip any still-visible cargo edge.
            if battle.is_carried(unit.id) {
                continue;
            }
            if owner_by_unit.get(&unit.id).copied() != Some(house_slot) {
                continue;
            }
            if scripted.busy(unit.id) {
                continue;
            }
            if self.reserved.contains_key(&unit.id) {
                continue;
            }
            if already.contains(&unit.id) || out.contains(&unit.id) {
                continue;
            }
            let Some(&type_idx) = self.unit_types.get(&unit.id) else {
                continue;
            };
            let Some(slot) = need.iter_mut().find(|(t, c)| *t == type_idx && *c > 0) else {
                continue;
            };
            slot.1 = slot.1.saturating_sub(1);
            out.push(unit.id);
            if need.iter().all(|&(_, c)| c == 0) {
                break;
            }
        }
    }

    fn has_deferred_capacity(&self, team_key: &str, spec: &TeamSpec, scripted: &Teams) -> bool {
        let active = scripted.active_count(team_key);
        let pending = self
            .requests
            .iter()
            .filter(|r| r.team_key == team_key)
            .count();
        active.saturating_add(pending) < pending_cap(spec.max)
    }

    fn remove_request(&mut self, idx: usize) {
        if idx >= self.requests.len() {
            return;
        }
        let removed = self.requests.remove(idx);
        for id in removed.pending {
            self.reserved.remove(&id);
        }
        self.reindex_reserved();
    }

    fn reindex_reserved(&mut self) {
        self.reserved.clear();
        for (idx, req) in self.requests.iter().enumerate() {
            for &id in &req.pending {
                self.reserved.insert(id, idx);
            }
        }
    }

    fn intern_type(&mut self, name: &str) -> Option<u32> {
        let key = normalize(name);
        if key.is_empty() {
            return None;
        }
        if let Some(&idx) = self.type_index.get(&key) {
            return Some(idx);
        }
        let idx = u32::try_from(self.type_index.len()).ok()?;
        self.type_names.push(key.clone());
        self.type_index.insert(key, idx);
        Some(idx)
    }
}

fn pending_cap(max: i32) -> usize {
    let m = if max == 0 { 1 } else { max };
    m.max(1) as usize
}

fn remaining_from_task_force(entries: &[TaskEntry]) -> Vec<(u32, u16)> {
    let mut out: Vec<(u32, u16)> = Vec::new();
    for e in entries {
        if let Some(slot) = out.iter_mut().find(|(t, _)| *t == e.type_idx) {
            slot.1 = slot.1.saturating_add(e.count);
        } else {
            out.push((e.type_idx, e.count));
        }
    }
    out
}

fn apply_picks_to_remaining(
    remaining: &mut [(u32, u16)],
    picks: &[u32],
    unit_types: &HashMap<u32, u32>,
) {
    for &id in picks {
        if let Some(&type_idx) = unit_types.get(&id) {
            let _ = take_slot(remaining, type_idx);
        }
    }
}

fn take_slot(remaining: &mut [(u32, u16)], type_idx: u32) -> bool {
    if let Some(slot) = remaining.iter_mut().find(|(t, c)| *t == type_idx && *c > 0) {
        slot.1 = slot.1.saturating_sub(1);
        true
    } else {
        false
    }
}

fn give_back_slot(remaining: &mut Vec<(u32, u16)>, type_idx: u32) {
    if let Some(slot) = remaining.iter_mut().find(|(t, _)| *t == type_idx) {
        slot.1 = slot.1.saturating_add(1);
    } else {
        remaining.push((type_idx, 1));
    }
}

fn side_of_first(battle: &Battle, ids: &[u32]) -> u8 {
    for &id in ids {
        if let Ok(i) = battle.units().binary_search_by_key(&id, |u| u.id) {
            let u = &battle.units()[i];
            if u.hp > 0 {
                return u.side;
            }
        }
        if let Some((_, u)) = battle.passengers().find(|(_, u)| u.id == id) {
            if u.hp > 0 {
                return u.side;
            }
        }
    }
    1
}

/// On-map or limbo passenger with hp > 0. Boarding alone is not loss.
fn recruit_member_alive(battle: &Battle, id: u32) -> bool {
    if let Ok(i) = battle.units().binary_search_by_key(&id, |u| u.id) {
        return battle.units()[i].hp > 0;
    }
    battle.passengers().any(|(_, u)| u.id == id && u.hp > 0)
}

fn read_task_force(
    index: &SectionIndex<'_>,
    id: &str,
    type_index: &mut HashMap<String, u32>,
    type_names: &mut Vec<String>,
) -> Option<Vec<TaskEntry>> {
    let entries = index.get(id)?;
    let mut out = Vec::new();
    // Sparse keys must not require walking up to the largest authored index.
    let mut slots = std::collections::BTreeMap::new();
    for (key, value) in entries {
        if let Ok(slot) = key.trim().parse::<u32>() {
            slots.entry(slot).or_insert(value.as_str());
        }
    }
    for raw in slots.into_values() {
        let mut parts = raw.splitn(2, ',');
        let count = parse_i32(parts.next().unwrap_or(""))?;
        if count <= 0 {
            continue;
        }
        let type_id = parts.next().unwrap_or("").trim();
        if type_id.is_empty() || is_none(type_id) {
            continue;
        }
        let key = normalize(type_id);
        let type_idx = if let Some(&idx) = type_index.get(&key) {
            idx
        } else {
            let idx = u32::try_from(type_index.len()).ok()?;
            type_names.push(key.clone());
            type_index.insert(key, idx);
            idx
        };
        let count = (count as i64).min(i64::from(u16::MAX)) as u16;
        out.push(TaskEntry { type_idx, count });
    }
    if out.is_empty() { None } else { Some(out) }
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
    use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};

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

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn campaign_battle(units: Vec<Unit>) -> Battle {
        let mut b = Battle::new(40, 40, units, vec![false; 40 * 40]);
        b.set_campaign(true);
        b
    }

    fn catalog_two_houses(full: bool, max: i32) -> Sections {
        let full_s = if full { "yes" } else { "no" };
        let max_s = max.to_string();
        let mut map = sections(&[
            ("Waypoints", &[("0", "1001")]),
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "3,0")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,E1")]),
            ("TeamTypes", &[("0", "allyTeam"), ("1", "enemyTeam")]),
        ]);
        map.insert(
            "allyTeam".into(),
            vec![
                ("House".into(), "Greece".into()),
                ("TaskForce".into(), "tf".into()),
                ("Script".into(), "sc".into()),
                ("Full".into(), full_s.into()),
                ("Max".into(), max_s.clone()),
            ],
        );
        map.insert(
            "enemyTeam".into(),
            vec![
                ("House".into(), "Russians".into()),
                ("TaskForce".into(), "tf".into()),
                ("Script".into(), "sc".into()),
                ("Full".into(), full_s.into()),
                ("Max".into(), max_s),
            ],
        );
        map
    }

    fn owners_two_houses() -> (HashMap<u32, usize>, HashMap<String, usize>) {
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("GREECE".into(), 0);
        house_pop_index.insert("GREEKS".into(), 0);
        house_pop_index.insert("RUSSIANS".into(), 1);
        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        owner_by_unit.insert(2, 0);
        owner_by_unit.insert(10, 1);
        owner_by_unit.insert(11, 1);
        (owner_by_unit, house_pop_index)
    }

    fn resolve_map<'a>(
        names: &'a HashMap<u32, &'a str>,
    ) -> impl Fn(u32) -> Option<(&'a str, bool)> + 'a {
        move |id| names.get(&id).map(|n| (*n, false))
    }

    #[test]
    fn waiting_teams_keep_fifo_order_and_reject_duplicates() {
        let mut secs = catalog_two_houses(false, 1);
        for i in 0..129 {
            let team = format!("T{i}");
            let def = secs["allyTeam"].clone();
            secs.insert(team.clone(), def);
            secs.get_mut("TeamTypes").unwrap().push(((i + 2).to_string(), team));
        }
        let mut recruiter = Recruiter::new(&secs);
        for i in 0..129 {
            recruiter.queue(ACT_CREATE_TEAM, &format!("T{i}"));
        }
        recruiter.queue(ACT_CREATE_TEAM, "T12");
        assert_eq!(recruiter.waiting.len(), 129);
        assert_eq!(recruiter.waiting_born.len(), 129);
        assert_eq!(recruiter.waiting.back().map(String::as_str), Some("T128"));
    }

    #[test]
    fn cross_house_same_type_is_not_stolen() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(10, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
            unit(11, SIDE_ENEMY, KIND_INFANTRY, 6, 6),
        ]);
        let names: HashMap<u32, &str> = [(1, "E1"), (10, "E1"), (11, "E1")].into_iter().collect();
        rec.observe(&battle, resolve_map(&names));
        let (owners, houses) = owners_two_houses();

        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert_eq!(scripted.active_count("allyTeam"), 0);
        assert!(!scripted.busy(10));
        assert!(!scripted.busy(11));
        assert!(
            rec.reserved.contains_key(&1) || rec.requests.iter().any(|r| r.pending.contains(&1))
        );
        assert!(!rec.reserved.contains_key(&10));
        assert!(!rec.reserved.contains_key(&11));
    }

    #[test]
    fn full_waits_then_starts_when_complete() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let names: HashMap<u32, &str> = [(1, "E1"), (2, "E1")].into_iter().collect();
        let (owners, houses) = owners_two_houses();

        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        let mut battle_one = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        rec.observe(&battle_one, resolve_map(&names));
        rec.run(&mut battle_one, &mut scripted, &owners, &houses, &[]);
        assert_eq!(scripted.active_count("allyTeam"), 0);

        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert_eq!(scripted.active_count("allyTeam"), 1);
        assert!(scripted.busy(1));
        assert!(scripted.busy(2));
    }

    #[test]
    fn destroy_cancels_pending_without_killing() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let mut battle = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        let names: HashMap<u32, &str> = [(1, "E1")].into_iter().collect();
        rec.observe(&battle, resolve_map(&names));
        let (owners, houses) = owners_two_houses();

        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);

        rec.queue(ACT_DESTROY_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert!(rec.requests.iter().all(|r| r.team_key != "ALLYTEAM"));
        assert!(rec.waiting.iter().all(|k| k != "ALLYTEAM"));
        assert_eq!(
            battle.units().iter().find(|u| u.id == 1).unwrap().hp,
            default_hp(KIND_INFANTRY)
        );
        assert_eq!(scripted.active_count("allyTeam"), 0);
    }

    #[test]
    fn never_fabricates_missing_types_or_buildings() {
        let secs = catalog_two_houses(false, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            unit(2, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        let names: HashMap<u32, &str> = [(1, "GAPILE"), (2, "MTNK")].into_iter().collect();
        rec.observe(&battle, resolve_map(&names));
        let (mut owners, houses) = owners_two_houses();
        owners.insert(1, 0);
        owners.insert(2, 0);

        let before = battle.units().len();
        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert_eq!(battle.units().len(), before);
        assert_eq!(scripted.active_count("allyTeam"), 0);
        assert!(!scripted.busy(1));
        assert!(!scripted.busy(2));
    }

    #[test]
    fn busy_unit_is_not_stolen() {
        let secs = catalog_two_houses(false, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        let names: HashMap<u32, &str> = [(1, "E1"), (2, "E1")].into_iter().collect();
        rec.observe(&battle, resolve_map(&names));
        let (owners, houses) = owners_two_houses();

        let other = scripted.start("enemyTeam", SIDE_ENEMY);
        assert_ne!(other, 0);
        scripted.attach(other, 1);
        assert!(scripted.busy(1));

        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert!(scripted.busy(1));
        assert_eq!(scripted.active_count("allyTeam"), 1);
        assert!(scripted.busy(2));
    }

    #[test]
    fn production_needs_lists_remaining_when_latched() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let names: HashMap<u32, &str> = [(1, "E1")].into_iter().collect();
        let (owners, houses) = owners_two_houses();
        rec.set_production("Greece", true);
        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        let mut battle = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        // Full=yes with only 1 of 2 E1 → Forming request keeps one remaining slot.
        assert!(
            !rec.production_needs().is_empty(),
            "production latch should surface missing TaskForce slots"
        );
        let (idx, count) = rec.production_needs()[0];
        assert!(count >= 1);
        assert_eq!(rec.type_name(idx), Some("E1"));
    }

    #[test]
    fn under_construction_deducts_from_production_needs() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let names: HashMap<u32, &str> = [(1, "E1")].into_iter().collect();
        let (owners, houses) = owners_two_houses();
        rec.set_production("Greece", true);
        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        let mut battle = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        rec.observe(&battle, resolve_map(&names));
        // One vacancy remains (Full=yes wants 2); covering it via under-construction
        // must clear the factory need list without inventing units.
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        let (idx, count) = rec.production_needs()[0];
        assert!(count >= 1);
        rec.run(
            &mut battle,
            &mut scripted,
            &owners,
            &houses,
            &[(idx, count)],
        );
        assert!(
            rec.production_needs().is_empty(),
            "under-construction must cover the remaining vacancy"
        );
    }

    #[test]
    fn cross_faction_production_rows_keep_house_order() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let names: HashMap<u32, &str> = [(1, "E1"), (10, "E1")].into_iter().collect();
        let (owners, houses) = owners_two_houses();
        // Both houses latched; each has a Forming request with remaining E1.
        rec.set_production("Greece", true);
        rec.set_production("Russians", true);
        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        rec.queue(ACT_CREATE_TEAM, "enemyTeam");
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(10, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
        ]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        let rows = rec.production_rows();
        assert!(
            !rows.is_empty(),
            "each latched house should surface its own vacancy"
        );
        // House order is by pop slot (Greece=0 before Russians=1).
        let mut last_slot = 0u32;
        for &(slot, _, count) in rows {
            assert!(count >= 1);
            assert!(slot >= last_slot, "rows must follow house_order slots");
            last_slot = slot;
        }
        // Foreign house units must not satisfy the other house's remaining.
        assert!(
            rows.iter().any(|&(s, _, _)| s == 0),
            "Greece vacancy must remain"
        );
        assert!(
            rows.iter().any(|&(s, _, _)| s == 1),
            "Russians vacancy must remain independently"
        );
    }

    #[test]
    fn detach_returns_slot_for_reselect() {
        let secs = catalog_two_houses(true, 1);
        let mut rec = Recruiter::new(&secs);
        let mut scripted = Teams::new(&secs);
        let names: HashMap<u32, &str> = [(1, "E1"), (2, "E1")].into_iter().collect();
        let (owners, houses) = owners_two_houses();

        rec.queue(ACT_CREATE_TEAM, "allyTeam");
        let mut battle_one = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        rec.observe(&battle_one, resolve_map(&names));
        rec.run(&mut battle_one, &mut scripted, &owners, &houses, &[]);
        assert!(rec.reserved.contains_key(&1));

        rec.detach(&[1]);
        assert!(!rec.reserved.contains_key(&1));

        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses, &[]);
        assert_eq!(scripted.active_count("allyTeam"), 1);
        assert!(scripted.busy(1));
        assert!(scripted.busy(2));
    }
}
