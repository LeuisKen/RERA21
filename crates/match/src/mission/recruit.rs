//! Bounded CreateTeam / DestroyTeam recruiter for campaign missions.
//! Recruits living non-building map units by TeamType House + TaskForce counts;
//! never spawns. Script launch goes through `scripts::Teams::{start,attach}`.

use std::collections::{HashMap, VecDeque};

use rera21_sim::battle::{Battle, KIND_BASE};

use super::Sections;
use super::scripts::Teams;

const MAX_PENDING_REQUESTS: usize = 64;
const MAX_WAITING: usize = 64;
const MAX_TYPE_NAMES: usize = 512;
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
    task_force: Vec<TaskEntry>,
    full: bool,
    /// Authored Max; `<= 0` behaves as capacity 1 for deferred creates.
    max: i32,
    recruiter: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Assemble before any script instance exists.
    Forming,
    /// Keep filling an already-started Recruiter instance.
    Augment { group: u32 },
}

struct Request {
    team_key: String,
    pending: Vec<u32>,
    /// Remaining TaskForce slots by type index.
    remaining: Vec<(u32, u16)>,
    mode: Mode,
}

/// Pending CreateTeam / DestroyTeam scheduler over existing battle units.
pub(super) struct Recruiter {
    teams: HashMap<String, TeamSpec>,
    /// Living unit id → interned type name index (filled by `observe`).
    unit_types: HashMap<u32, u32>,
    /// Normalized type name → dense index (never shrinks).
    type_index: HashMap<String, u32>,
    /// Reserved unit → owning request index into `requests`.
    reserved: HashMap<u32, usize>,
    requests: Vec<Request>,
    /// CreateTeam intents waiting for Max capacity (FIFO).
    waiting: VecDeque<String>,
    /// DestroyTeam team keys to apply on `run` (deduped per queue).
    cancels: Vec<String>,
    scratch_ids: Vec<u32>,
}

impl Recruiter {
    pub(super) fn new(sections: &Sections) -> Self {
        let index = SectionIndex::new(sections);
        let mut type_index = HashMap::new();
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
                if let Some(entries) = read_task_force(&index, id, &mut type_index) {
                    task_forces.insert(key, entries);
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
                teams.insert(
                    key,
                    TeamSpec {
                        house,
                        task_force,
                        full,
                        max,
                        recruiter,
                    },
                );
            }
        }

        Self {
            teams,
            unit_types: HashMap::new(),
            type_index,
            reserved: HashMap::new(),
            requests: Vec::new(),
            waiting: VecDeque::new(),
            cancels: Vec::new(),
            scratch_ids: Vec::new(),
        }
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
                if self.waiting.len() >= MAX_WAITING {
                    return;
                }
                self.waiting.push_back(key);
            }
            ACT_DESTROY_TEAM if !self.cancels.iter().any(|k| k == &key) => {
                self.cancels.push(key);
            }
            _ => {}
        }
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
    ) {
        self.apply_cancels(battle, scripted);
        self.prune_lost(battle, owner_by_unit, house_pop_index);
        self.promote_waiting(battle, scripted, owner_by_unit, house_pop_index);
        self.progress_requests(battle, scripted, owner_by_unit, house_pop_index);
    }

    fn apply_cancels(&mut self, battle: &mut Battle, scripted: &mut Teams) {
        if self.cancels.is_empty() {
            return;
        }
        let cancels = std::mem::take(&mut self.cancels);
        for team_key in cancels {
            self.waiting.retain(|k| k != &team_key);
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
            let Some(spec) = self.teams.get(&team_key).cloned() else {
                self.waiting.pop_front();
                continue;
            };
            let Some(&house_slot) = house_pop_index.get(&spec.house) else {
                self.waiting.pop_front();
                continue;
            };

            let mut remaining = remaining_from_task_force(&spec.task_force);
            let mut picks = Vec::new();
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
            let can_start_now = complete || (!spec.full && !picks.is_empty());

            if can_start_now {
                self.waiting.pop_front();
                if picks.is_empty() {
                    continue;
                }
                let side = side_of_first(battle, &picks);
                let group = scripted.start(&team_key, side);
                for &id in &picks {
                    scripted.attach(group, id);
                }
                let keep_augment = !complete && spec.recruiter && !spec.full && group != 0;
                if keep_augment && self.requests.len() < MAX_PENDING_REQUESTS {
                    self.requests.push(Request {
                        team_key,
                        pending: Vec::new(),
                        remaining,
                        mode: Mode::Augment { group },
                    });
                }
                continue;
            }

            // Defer: occupy a Max pending slot, or wait at the front.
            if !self.has_deferred_capacity(&team_key, &spec, scripted) {
                break;
            }
            if self.requests.len() >= MAX_PENDING_REQUESTS {
                break;
            }
            self.waiting.pop_front();
            let req_idx = self.requests.len();
            for &id in &picks {
                self.reserved.insert(id, req_idx);
            }
            self.requests.push(Request {
                team_key,
                pending: picks,
                remaining,
                mode: Mode::Forming,
            });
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
            let Some(spec) = self.teams.get(&team_key).cloned() else {
                self.remove_request(idx);
                continue;
            };
            let Some(&house_slot) = house_pop_index.get(&spec.house) else {
                self.remove_request(idx);
                continue;
            };

            let mut picks = Vec::new();
            self.pick_candidates(
                battle,
                scripted,
                owner_by_unit,
                house_slot,
                (&self.requests[idx].remaining, &self.requests[idx].pending),
                &mut picks,
            );
            for &id in &picks {
                let Some(&type_idx) = self.unit_types.get(&id) else {
                    continue;
                };
                if !take_slot(&mut self.requests[idx].remaining, type_idx) {
                    continue;
                }
                self.reserved.insert(id, idx);
                self.requests[idx].pending.push(id);
            }

            let complete = self.requests[idx].remaining.iter().all(|&(_, c)| c == 0);
            let has_members = !self.requests[idx].pending.is_empty();
            let mode = self.requests[idx].mode;

            match mode {
                Mode::Forming => {
                    let start_now = complete || (has_members && !spec.full);
                    if !start_now || !has_members {
                        idx = idx.saturating_add(1);
                        continue;
                    }
                    let members = std::mem::take(&mut self.requests[idx].pending);
                    for &id in &members {
                        self.reserved.remove(&id);
                    }
                    let side = side_of_first(battle, &members);
                    let group = scripted.start(&team_key, side);
                    for &id in &members {
                        scripted.attach(group, id);
                    }
                    let keep_augment = !complete && spec.recruiter && !spec.full && group != 0;
                    if keep_augment {
                        self.requests[idx].mode = Mode::Augment { group };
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
        if self.type_index.len() >= MAX_TYPE_NAMES {
            return None;
        }
        let idx = self.type_index.len() as u32;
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
) -> Option<Vec<TaskEntry>> {
    let entries = index.get(id)?;
    let mut out = Vec::new();
    for slot in 0..32u32 {
        let Some(raw) = entry(entries, &slot.to_string()) else {
            continue;
        };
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
            if type_index.len() >= MAX_TYPE_NAMES {
                continue;
            }
            let idx = type_index.len() as u32;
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
        rec.run(&mut battle, &mut scripted, &owners, &houses);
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
        rec.run(&mut battle_one, &mut scripted, &owners, &houses);
        assert_eq!(scripted.active_count("allyTeam"), 0);

        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses);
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
        rec.run(&mut battle, &mut scripted, &owners, &houses);

        rec.queue(ACT_DESTROY_TEAM, "allyTeam");
        rec.run(&mut battle, &mut scripted, &owners, &houses);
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
        rec.run(&mut battle, &mut scripted, &owners, &houses);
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
        rec.run(&mut battle, &mut scripted, &owners, &houses);
        assert!(scripted.busy(1));
        assert_eq!(scripted.active_count("allyTeam"), 1);
        assert!(scripted.busy(2));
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
        rec.run(&mut battle_one, &mut scripted, &owners, &houses);
        assert!(rec.reserved.contains_key(&1));

        rec.detach(&[1]);
        assert!(!rec.reserved.contains_key(&1));

        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        rec.observe(&battle, resolve_map(&names));
        rec.run(&mut battle, &mut scripted, &owners, &houses);
        assert_eq!(scripted.active_count("allyTeam"), 1);
        assert!(scripted.busy(1));
        assert!(scripted.busy(2));
    }
}
