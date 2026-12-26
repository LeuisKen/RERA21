//! Bounded deterministic TeamType script interpreter for campaign missions.
//! Parses TeamTypes → Script → ScriptTypes / Waypoints; drives Battle via
//! campaign-only script orders. Group `0` means no script.

mod objectives;
mod orders;
mod powers;

pub(super) use orders::facility_mark as orders_facility_mark;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rera21_sim::battle::{
    Battle, CampaignEvent, Holder, KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_ALLY, SIDE_ENEMY,
    SIDE_NEUTRAL, SIDE_PLAYER, TICKS_PER_SECOND,
};

const MAX_SCRIPT_SLOTS: usize = 50;
const MAX_STEPS_PER_TICK: u32 = 16;
const MOVE_TIMEOUT_TICKS: u32 = TICKS_PER_SECOND.saturating_mul(120);
/// LoadOntoTransport wait budget; matches boarding reservation lifetime.
const LOAD_TIMEOUT_TICKS: u32 = TICKS_PER_SECOND.saturating_mul(30);
/// Deploy (9) refusal wait for the non-aiTriggerDifficulty campaign path.
/// TODO(compat): when house aiTriggerDifficulty is visible here, lobby native uses 1 tick.
const DEPLOY_RETRY_TICKS: u32 = 15;
const ATTACK_MISS_WAIT: u32 = 1;
/// Pause before looking again for a way into, or a shot at, the named building.
const ENGAGE_RETRY_TICKS: u32 = TICKS_PER_SECOND;
/// AssignMission refresh interval (native TeamClass ~15 ticks).
const ASSIGN_REFRESH_TICKS: u32 = TICKS_PER_SECOND;

const ACT_ATTACK: u32 = 0;
const ACT_ATTACK_WAYPOINT: u32 = 1;
const ACT_MOVE_WAYPOINT: u32 = 3;
const ACT_GUARD: u32 = 5;
const ACT_JUMP: u32 = 6;
const ACT_UNLOAD: u32 = 8;
const ACT_DEPLOY: u32 = 9;
const ACT_FOLLOW_FRIENDLIES: u32 = 10;
const ACT_ASSIGN_MISSION: u32 = 11;
const ACT_IDLE_ANIM: u32 = 13;
const ACT_LOAD: u32 = 14;
const ACT_PATROL: u32 = 16;
const ACT_CHANGE_SCRIPT: u32 = 17;
const ACT_CHANGE_TEAM: u32 = 18;
const ACT_PANIC: u32 = 19;
const ACT_CHANGE_HOUSE: u32 = 20;
const ACT_SCATTER: u32 = 21;
const ACT_MOVE_TO_SHROUD: u32 = 22;
const ACT_PLAY_SPEECH: u32 = 24;
const ACT_PLAY_SOUND: u32 = 25;
const ACT_BEGIN_PRODUCTION: u32 = powers::ACT_BEGIN_PRODUCTION;
const ACT_FIRE_SALE: u32 = 30;
const ACT_CENTER_VIEW: u32 = 34;
const ACT_DELETE_TEAM: u32 = 37;
const ACT_SET_LOCAL: u32 = 39;
const ACT_CLEAR_LOCAL: u32 = 40;
const ACT_UNPANIC: u32 = 41;
const ACT_FORCE_FACING: u32 = 42;
const ACT_WAIT_FULL: u32 = 43;
const ACT_TRUCK_UNLOAD: u32 = 44;
const ACT_TRUCK_LOAD: u32 = 45;
const ACT_ATTACK_ENEMY_BUILDING: u32 = 46;
const ACT_MOVE_ENEMY_BUILDING: u32 = 47;
const ACT_SCOUT: u32 = 48;
const ACT_SUCCESS: u32 = 49;
const ACT_FLASH: u32 = 50;
const ACT_PLAY_ANIM: u32 = 51;
const ACT_GATHER_ENEMY: u32 = 53;
const ACT_GATHER_BASE: u32 = 54;
const ACT_IRON_CURTAIN: u32 = powers::ACT_IRON_CURTAIN;
const ACT_CHRONO_ATTACK_BUILDING: u32 = powers::ACT_CHRONO_ATTACK_BUILDING;
const ACT_CHRONO_ATTACK: u32 = powers::ACT_CHRONO_ATTACK;
const ACT_MOVE_OWN_BUILDING: u32 = 58;
const ACT_ATTACK_BUILDING_WP: u32 = 59;
const ACT_ENTER_GRINDER: u32 = orders::ACT_ENTER_GRINDER;
const ACT_ENTER_TANK_BUNKER: u32 = orders::ACT_ENTER_TANK_BUNKER;
const ACT_ENTER_BIO_REACTOR: u32 = orders::ACT_ENTER_BIO_REACTOR;
const ACT_ENTER_BATTLE_BUNKER: u32 = orders::ACT_ENTER_BATTLE_BUNKER;
/// EnterNearestOccupiableBuilding — distinct from 60–63 facility enters.
const ACT_ENTER_NEAREST: u32 = 64;

/// Mission flash / cue / owner / House tables borrowed for one `tick_teams` pass.
/// House maps are Mission truth for the ScriptFx lifetime — no Teams-side copies.
pub(super) struct ScriptFx<'a> {
    pub owner_by_unit: &'a mut HashMap<u32, usize>,
    pub flashes: &'a mut super::flashes::Flashes,
    pub cues: &'a mut Vec<super::MissionCue>,
    pub cue_seq: &'a mut u32,
    pub tick: u32,
    pub house_by_id: &'a HashMap<i64, String>,
    pub house_pop_index: &'a HashMap<String, usize>,
    pub player_keys: &'a HashSet<String>,
    pub ally_keys: &'a HashSet<String>,
    /// Vehicle DeploysInto morph context from the mission outer layer.
    /// Absent in this file's constructions; other stations wire real Rules/Factory/meta.
    pub deploy: Option<crate::battle::ScriptDeploy<'a>>,
    /// Live Support catalog for real IronCurtain / ChronoSphere team fires.
    pub support: Option<&'a mut crate::battle::support::Support>,
}

impl ScriptFx<'_> {
    fn push_camera_cue(&mut self, speed: i32, [x, y, _]: [i32; 3]) {
        // Snapshot the leader's feet once. Its reserved cell may be a stride ahead.
        let cell = ((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        let offset = (x - cell.0 * 256, y - cell.1 * 256);
        self.push_cue(48, speed.to_string(), Some(cell), offset);
    }

    fn push_cue(
        &mut self,
        kind: u32,
        value: String,
        cell: Option<(i32, i32)>,
        camera_offset: (i32, i32),
    ) {
        *self.cue_seq = self.cue_seq.saturating_add(1);
        self.cues.push(super::MissionCue {
            seq: *self.cue_seq,
            tick: self.tick,
            kind,
            value,
            x: cell.map(|p| p.0),
            y: cell.map(|p| p.1),
            camera_offset,
            duration: None,
        });
    }

    /// Same polarity as `effects::effect_side` / `Mission::side_of` for ChangeHouse.
    fn house_side(&self, owner: &str) -> u8 {
        let key = normalize(owner);
        if key == "NEUTRAL" || key == "SPECIAL" {
            // effects.rs SIDE_NON_ENEMY == SIDE_ALLY
            SIDE_ALLY
        } else if self.player_keys.contains(&key) {
            SIDE_PLAYER
        } else if self.ally_keys.contains(&key) {
            SIDE_ALLY
        } else {
            SIDE_ENEMY
        }
    }

    fn resolve_house(&self, house_id: i64) -> Option<(usize, u8)> {
        let owner = self.house_by_id.get(&house_id)?;
        let slot = *self.house_pop_index.get(&normalize(owner))?;
        let side = self.house_side(owner);
        Some((slot, side))
    }
}

#[derive(Clone)]
struct ScriptDef {
    actions: Vec<Action>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Action {
    pub(crate) kind: u32,
    pub(crate) param: i32,
}

#[derive(Clone)]
struct TeamScriptRef {
    /// Dense TeamType index (stable; parallel to `team_order`).
    idx: u32,
    /// Index into `scripts` catalog; absent / empty → group 0.
    script: Option<usize>,
    capture_decision: u8,
    group: i32,
    priority: i32,
    members_recruitable: bool,
    /// TeamTypes `Full=yes` — reinforcement preload only (not recruit).
    full: bool,
}

impl TeamScriptRef {
    fn assign(&self, states: &mut HashMap<u32, super::Recruitment>, id: u32) {
        if self.group == -1 && self.members_recruitable {
            if let Some(state) = states.get_mut(&id) {
                state.group = -1;
                state.automatic = true;
            }
        } else {
            let state = states.entry(id).or_default();
            state.group = self.group;
            state.automatic = self.members_recruitable;
        }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Phase {
    /// The placement visit binds members and preloads cargo before the script runs.
    Placed,
    /// Evaluate / dispatch the current script line.
    Ready,
    /// The current order needs a field member. Resume on a real touchdown.
    AwaitingLanding,
    /// A completed line commits its next cursor at the next team visit.
    JumpPending { index: usize },
    /// Preserve the patrol leg while a shared contact interrupts travel.
    Patrolling {
        x: i32,
        y: i32,
        issued: bool,
        contact: Option<u32>,
    },
    /// Move orders are issued once and advance when idle or timed out.
    Moving {
        x: i32,
        y: i32,
        waited: u32,
        issued: bool,
    },
    /// Guard until `battle.tick_count() >= end_tick` (start + secs×15).
    Guarding { end_tick: u32 },
    /// Attack a selected target, or wait briefly when none matched.
    Attacking {
        target: Option<u32>,
        waited: u32,
        issued: bool,
    },
    /// Enter or attack one building until it is gone, changes hands or nobody
    /// is left to do it. `rest` spaces out retries for members that found
    /// nothing to do there.
    Engaging {
        target: u32,
        holder: Holder,
        rest: u32,
    },
    /// AssignMission (11): terminal line; refresh idle bound members every 15 ticks.
    Assigning { mission: i32, waited: u32 },
    /// Unload (8): retry until cabins empty, then apply snapshotted policy.
    Unloading { policy: u8, issued: bool },
    /// LoadOntoTransport (14): board until done or timed out.
    Loading { waited: u32, issued: bool },
    /// WaitUntilFullyLoaded (43): hold while any bound member still has vacancies.
    WaitingFull,
    /// ForceFacing (42): turn already issued in Ready; advance when all bound idle.
    Turning,
    /// Panic (19) / Scatter (21): moves issued once; advance when tracked movers settle.
    Scattering,
    /// Deploy (9): wait then retry only vehicles that returned Some(false).
    Deploying { waited: u32 },
    /// ChangeScript attached a replacement; cursor stays at -1 until a separate
    /// legitimate script start. Production Advance / runScript is not wired above
    /// this interpreter, so the hold persists across ticks (no auto line-0).
    ScriptHold,
    /// Failed ChangeScript / ChangeTeam: stay on the current line without re-dispatch.
    LineHold,
    /// ChangeTeam activation: one-tick delay (WaitTicks 1) before line 0.
    ResumePending,
    /// IronCurtainTeam (55): charge nearly ready — re-evaluate same line next tick.
    IronWaiting,
    /// ChronoAttack (56/57): fired; advance when `battle.tick_count() >= advance_at`.
    ChronoPending { advance_at: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assembly {
    Filling,
    Joined,
    Regroup,
    Ready,
}

struct Group {
    assembly: Assembly,
    /// Normalized TeamType id — not ScriptType; shared scripts stay distinct.
    team: String,
    /// Dense TeamType index for O(1) active counts (House×TeamType key).
    team_idx: u32,
    side: u8,
    script: usize,
    index: usize,
    phase: Phase,
    members: Vec<u32>,
    done: bool,
    /// Full reinforcement: one-shot instant `script_load` before the first step.
    preload: bool,
    /// The reinforcement manifest holds the members until touchdown. Its
    /// team can already run script lines that do not require a field body.
    in_transit: bool,
    /// Carriers snapshotted when unload (8) begins.
    snap_carriers: Vec<u32>,
    /// Cabin members snapshotted when unload (8) begins.
    snap_passengers: Vec<u32>,
    /// Members that successfully received a Panic/Scatter move this line (per group).
    scatter_movers: Vec<u32>,
    /// Vehicles awaiting Deploy retry after Some(false); never holds infantry.
    deploy_retry: Vec<u32>,
    /// Interrupted movers still owe this script line a visit to the waypoint.
    suspended_movers: Vec<u32>,
    /// Success (49) latch; weight feedback fires once on release / cleanup.
    succeeded: bool,
    /// When false, drop skips AITrigger weight (ChangeTeam handoff).
    weight_on_drop: bool,
    /// Recruiter / mission birth sequence for TotalAITeamCap eviction age.
    born_seq: u32,
}

impl Group {
    fn alive(&self) -> bool {
        !self.done && (self.in_transit || !self.members.is_empty())
    }
}

/// Live TeamType script instances keyed by group id (`0` reserved = none).
pub(super) struct Teams {
    scripts: Vec<ScriptDef>,
    /// Normalized TeamType id → script catalog index.
    teams: HashMap<String, TeamScriptRef>,
    /// TeamTypes list order for ChangeTeam (18) operands — not HashMap walk order.
    team_order: Vec<String>,
    /// Live non-done group counts by dense TeamType index (capacity reused).
    active_by_team: Vec<u32>,
    waypoints: HashMap<u32, (i32, i32)>,
    stray: u32,
    patrol_scan: u32,
    leadership: Vec<i32>,
    patrol_cell: Vec<u32>,
    groups: BTreeMap<u32, Group>,
    unit_group: HashMap<u32, u32>,
    /// Object attributes persist after a group releases its members.
    recruitment: HashMap<u32, super::Recruitment>,
    next_group: u32,
    /// Reused across ticks / in-frame steps to avoid per-step Vec allocs.
    scratch_ids: Vec<u32>,
    scratch_members: Vec<u32>,
    /// Scratch house slots for one-pass superweapon gate sync.
    scratch_houses: Vec<u32>,
    /// One mission-wide MT19937 stream for scripted scatter picks (not per group).
    rng: super::script_rng::ScriptRng,
    /// Units eligible for TruckLoad / TruckUnload imagery (TRUCKA/TRUCKB ids).
    /// Outer layer fills via [`Teams::mark_truck_eligible`] / Mission::mark_script_trucks.
    truck_eligible: HashSet<u32>,
    /// Campaign supply-truck loaded imagery flag (opcodes 44/45).
    truck_loaded: HashSet<u32>,
    /// Building AbilityProfile marks for facility enter (60–63).
    facility_marks: HashMap<u32, orders::FacilityMark>,
    /// Detached grind / absorb seeks completed across ticks.
    facility_seeks: Vec<orders::FacilitySeek>,
    /// Houses that ran BeginProduction (29); pop index keys.
    production_houses: BTreeSet<u32>,
    /// Iron Curtain charge gates by house pop index.
    iron_gates: HashMap<u32, powers::SuperGate>,
    /// ChronoSphere charge gates by house pop index.
    chrono_gates: HashMap<u32, powers::SuperGate>,
    /// Unit id → exclusive end tick for script iron protection.
    iron_until: HashMap<u32, u32>,
    /// IronCurtainDuration ticks (CombatDamage); 0 → default 750.
    iron_frames: u32,
    /// FireSale (30) house names queued for Mission → WorldEffect.
    pending_fire_sales: Vec<String>,
    /// TeamType outcomes (Success latch / natural end / DestroyTeam) for AITrigger weights.
    pending_outcomes: Vec<(String, bool)>,
}

impl super::Mission {
    pub(crate) fn bind_patrol(&mut self, sections: &super::Sections, rules: &crate::rules::Rules) {
        self.scripted.bind_patrol(sections, rules);
    }

    pub(crate) fn pending_full_transport(&self, group: u32) -> bool {
        self.scripted
            .groups
            .get(&group)
            .is_some_and(|g| !g.done && g.preload)
    }

    pub(crate) fn finish_full_transport(&mut self, group: u32) {
        if let Some(g) = self.scripted.groups.get_mut(&group) {
            g.preload = false;
        }
    }
}

fn patrol_interval(raw: Option<&str>) -> u32 {
    let minutes = raw
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.016);
    ((minutes * f64::from(TICKS_PER_SECOND * 60)) as u32).max(1)
}

impl Teams {
    /// Read the final rules overlay once. Catalog ordinals stay valid across
    /// reinforcements and changes of ownership.
    pub(super) fn bind_patrol(&mut self, sections: &super::Sections, rules: &crate::rules::Rules) {
        if let Some(plan) = &rules.ai_plan {
            self.stray = plan.programs.stray_256;
        }
        self.leadership.clear();
        self.leadership.resize(rules.iter().count(), 5);
        for (section, entries) in sections {
            let last = |key: &str| {
                entries
                    .iter()
                    .rev()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, raw)| raw.as_str())
            };
            if section.eq_ignore_ascii_case("AI") {
                self.patrol_scan = patrol_interval(last("PatrolScan"));
            } else if let Some(raw) = last("LeadershipRating")
                && let Some(techno) = rules.get(section)
                && let Some(slot) = self.leadership.get_mut(usize::from(techno.index))
            {
                *slot = raw.trim().parse().unwrap_or(5);
            }
        }
    }

    pub(super) fn new(sections: &super::Sections) -> Self {
        let index = SectionIndex::new(sections);
        let waypoints = super::waypoint_cells(index.get("Waypoints"));
        let (scripts, script_ids) = read_scripts(&index);
        let (teams, team_order) = read_team_scripts(&index, &script_ids);
        let active_by_team = vec![0u32; team_order.len()];
        Self {
            scripts,
            teams,
            team_order,
            active_by_team,
            waypoints,
            stray: 2 * 256,
            patrol_scan: patrol_interval(None),
            leadership: Vec::new(),
            patrol_cell: Vec::new(),
            groups: BTreeMap::new(),
            unit_group: HashMap::new(),
            recruitment: HashMap::new(),
            next_group: 1,
            scratch_ids: Vec::new(),
            scratch_members: Vec::new(),
            scratch_houses: Vec::new(),
            rng: super::script_rng::ScriptRng::new(0),
            truck_eligible: HashSet::new(),
            truck_loaded: HashSet::new(),
            facility_marks: HashMap::new(),
            facility_seeks: Vec::new(),
            production_houses: BTreeSet::new(),
            iron_gates: HashMap::new(),
            chrono_gates: HashMap::new(),
            iron_until: HashMap::new(),
            iron_frames: 750,
            pending_fire_sales: Vec::new(),
            pending_outcomes: Vec::new(),
        }
    }

    /// Drain TeamType success/failure rows for AITrigger weight feedback.
    /// Appends into `out` (capacity reused by the caller) then clears the pending buffer.
    pub(in crate::mission) fn drain_team_outcomes(&mut self, out: &mut Vec<(String, bool)>) {
        out.append(&mut self.pending_outcomes);
    }

    /// Drain TeamType success/failure rows for AITrigger weight feedback.
    pub(in crate::mission) fn take_team_outcomes(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.pending_outcomes)
    }

    /// Dense TeamTypes list order (parallel to [`Self::active_counts`]).
    pub(super) fn team_order(&self) -> &[String] {
        &self.team_order
    }

    /// Live non-done group counts by dense TeamType index.
    pub(super) fn active_counts(&self) -> &[u32] {
        &self.active_by_team
    }

    fn push_team_outcome(&mut self, team: String, succeeded: bool) {
        if team.is_empty() || is_none(&team) {
            return;
        }
        self.pending_outcomes.push((team, succeeded));
    }

    /// Mark campaign trucks eligible for opcodes 44/45.
    /// Outer mission layer supplies TRUCKA/TRUCKB ids until a type catalog lands.
    pub(super) fn mark_truck_eligible(&mut self, ids: &[u32]) {
        for &id in ids {
            self.truck_eligible.insert(id);
        }
    }

    /// Whether campaign truck `id` currently uses the loaded imagery flag.
    pub(super) fn truck_is_loaded(&self, id: u32) -> bool {
        self.truck_loaded.contains(&id)
    }

    /// Reset the campaign script RNG once per mission load / replay.
    /// Never re-seed per member or per script line.
    pub(super) fn set_script_seed(&mut self, seed: u32) {
        self.rng = super::script_rng::ScriptRng::new(seed);
    }

    /// Allocate a group for `team_id`. Returns `0` when the team has no usable script
    /// or its nonzero group ID space is exhausted.
    pub(super) fn start(&mut self, team_id: &str, side: u8) -> u32 {
        let key = normalize(team_id);
        if key.is_empty() || is_none(&key) {
            return 0;
        }
        let Some(team) = self.teams.get(&key) else {
            return 0;
        };
        let team_idx = team.idx;
        let Some(script) = team.script else {
            return 0;
        };
        if self
            .scripts
            .get(script)
            .is_none_or(|s| s.actions.is_empty())
        {
            return 0;
        }
        if self.next_group == 0 {
            return 0;
        }
        let id = self.next_group;
        self.next_group = self.next_group.checked_add(1).unwrap_or(0);
        self.groups.insert(
            id,
            Group {
                assembly: Assembly::Ready,
                team: key,
                team_idx,
                side,
                script,
                index: 0,
                phase: Phase::Ready,
                members: Vec::new(),
                done: false,
                preload: false,
                in_transit: false,
                snap_carriers: Vec::new(),
                snap_passengers: Vec::new(),
                scatter_movers: Vec::new(),
                deploy_retry: Vec::new(),
                suspended_movers: Vec::new(),
                succeeded: false,
                weight_on_drop: true,
                born_seq: 0,
            },
        );
        if let Some(slot) = self.active_by_team.get_mut(team_idx as usize) {
            *slot = slot.saturating_add(1);
        }
        id
    }

    /// Like [`Self::start`], stamping `born_seq` for AI team-cap eviction age.
    pub(super) fn start_with_born(&mut self, team_id: &str, side: u8, born_seq: u32) -> u32 {
        let id = self.start(team_id, side);
        if id != 0 {
            if let Some(g) = self.groups.get_mut(&id) {
                g.born_seq = born_seq;
            }
        }
        id
    }

    /// Reinforcement entry: like [`Self::start`], but `Full=yes` teams preload cargo
    /// once before the first script step. Recruit must keep using [`Self::start`].
    pub(super) fn start_arrival(&mut self, team_id: &str, side: u8) -> u32 {
        let full = self.teams.get(&normalize(team_id)).is_some_and(|t| t.full);
        let id = self.start(team_id, side);
        if id == 0 {
            return 0;
        }
        if let Some(g) = self.groups.get_mut(&id) {
            g.preload = full;
            g.phase = Phase::Placed;
        }
        id
    }

    /// The carrier is not a team member. It owns the manifest, so there is
    /// no second Full preload to perform when the passengers reach the ground.
    pub(super) fn start_airlift(&mut self, team_id: &str, side: u8) -> u32 {
        let id = self.start(team_id, side);
        if let Some(group) = self.groups.get_mut(&id) {
            group.in_transit = true;
        }
        id
    }

    /// A late passenger joins the current line, without resetting its clock
    /// or issuing a new order to members already on the ground.
    pub(super) fn land_airlift_member(&mut self, group: u32, id: u32, battle: &mut Battle) {
        let Some(g) = self.groups.get(&group) else {
            return;
        };
        if g.done || !g.in_transit || self.busy(id) {
            return;
        }
        let (side, phase) = (g.side, g.phase);
        self.attach(group, id);
        match phase {
            Phase::AwaitingLanding => {
                if let Some(g) = self.groups.get_mut(&group) {
                    g.phase = Phase::Ready;
                }
            }
            Phase::Moving {
                x, y, issued: true, ..
            }
            | Phase::Patrolling {
                x,
                y,
                issued: true,
                contact: None,
            } => battle.script_move(side, &[id], x, y),
            Phase::Patrolling {
                contact: Some(target),
                ..
            } if target_alive(battle, target) => battle.script_attack(side, &[id], target),
            Phase::Attacking {
                target: Some(target),
                issued: true,
                ..
            } if target_alive(battle, target) => battle.script_attack(side, &[id], target),
            Phase::Assigning { mission, .. } => battle.script_assign(side, &[id], mission),
            _ => {}
        }
    }

    /// Commit exactly once, even when the entire manifest has been lost.
    /// A removed or completed script cannot be recreated by a late landing.
    pub(super) fn finish_airlift(&mut self, id: u32) -> bool {
        let Some(group) = self.groups.get_mut(&id) else {
            return false;
        };
        if group.done || !std::mem::take(&mut group.in_transit) {
            return false;
        }
        if matches!(group.phase, Phase::AwaitingLanding) {
            group.phase = Phase::Ready;
        }
        true
    }

    pub(super) fn seed_recruitment(&mut self, rows: &[(u32, super::Recruitment)]) {
        self.recruitment.extend(rows.iter().copied());
    }

    pub(super) fn recruit_policy(&self, key: &str, active: Option<u32>) -> (i32, i32, bool) {
        let Some(spec) = self.teams.get(key) else {
            return (-1, 7, false);
        };
        // A team that has yet to form has no current action, even if
        // its script starts with Unload.
        let action = active
            .and_then(|id| self.groups.get(&id))
            .filter(|g| g.assembly == Assembly::Ready)
            .and_then(|g| self.scripts[g.script].actions.get(g.index));
        (
            spec.group,
            spec.priority,
            action.is_some_and(|line| line.kind == ACT_UNLOAD),
        )
    }

    pub(super) fn recruit_state(&self, id: u32, priority: i32) -> Option<super::Recruitment> {
        if let Some(current) = self.unit_group.get(&id).and_then(|g| self.groups.get(g))
            && self
                .teams
                .get(&current.team)
                .is_none_or(|old| old.priority >= priority)
        {
            return None;
        }
        Some(self.recruitment.get(&id).copied().unwrap_or_default())
    }

    pub(super) fn forming_members(&self, group: u32) -> &[u32] {
        self.groups
            .get(&group)
            .map_or(&[], |g| g.members.as_slice())
    }

    pub(super) fn set_assembly(&mut self, group: u32, complete: bool) {
        if let Some(g) = self.groups.get_mut(&group) {
            g.assembly = if complete {
                Assembly::Joined
            } else {
                Assembly::Filling
            };
        }
    }

    /// Whether `id` is still bound to a live script group.
    pub(super) fn busy(&self, id: u32) -> bool {
        self.unit_group.contains_key(&id)
    }

    /// A live group has field members or an outstanding airlift manifest.
    pub(super) fn group_alive(&self, group: u32) -> bool {
        if group == 0 {
            return false;
        }
        let Some(g) = self.groups.get(&group) else {
            return false;
        };
        g.alive()
    }

    /// Active (non-done) instances for this TeamType, not ScriptType.
    /// Uses the dense TeamType index — no per-call group scan.
    /// Exact key hit skips normalize when the caller already passes a catalog key.
    pub(super) fn active_count(&self, team_id: &str) -> usize {
        if let Some(team) = self.teams.get(team_id) {
            return self
                .active_by_team
                .get(team.idx as usize)
                .copied()
                .unwrap_or(0) as usize;
        }
        let key = normalize(team_id);
        if key.is_empty() || is_none(&key) {
            return 0;
        }
        let Some(team) = self.teams.get(&key) else {
            return 0;
        };
        self.active_by_team
            .get(team.idx as usize)
            .copied()
            .unwrap_or(0) as usize
    }

    /// Rebuild dense active counts from live groups (call once per recruit pass).
    pub(super) fn rebuild_active_counts(&mut self) {
        for c in &mut self.active_by_team {
            *c = 0;
        }
        for g in self.groups.values() {
            if g.done {
                continue;
            }
            if let Some(c) = self.active_by_team.get_mut(g.team_idx as usize) {
                *c = c.saturating_add(1);
            }
        }
    }

    /// Current-group membership for flash action 104: non-done groups of `team_id`,
    /// only units still bound to that group, sorted and stably deduped by id.
    pub(super) fn members_for_flash(&self, team_id: &str) -> Vec<u32> {
        let key = normalize(team_id);
        if key.is_empty() || is_none(&key) {
            return Vec::new();
        }
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for (&gid, g) in &self.groups {
            if g.done || g.team != key {
                continue;
            }
            for &uid in &g.members {
                if self.unit_group.get(&uid) == Some(&gid) && seen.insert(uid) {
                    ids.push(uid);
                }
            }
        }
        ids.sort_unstable();
        ids
    }

    /// Oldest live group admitted by `admit(team_key)`.
    /// Returns `(group_id, born_seq, team_key)`; `born_seq` falls back to group id.
    pub(super) fn oldest_live_group(
        &self,
        mut admit: impl FnMut(&str) -> bool,
    ) -> Option<(u32, u32, &str)> {
        let mut best: Option<(u32, u32, &str)> = None;
        for (&gid, g) in &self.groups {
            if g.done || !admit(&g.team) {
                continue;
            }
            let born = if g.born_seq == 0 { gid } else { g.born_seq };
            best = Some(match best {
                Some((bg, bb, bt)) if bb < born || (bb == born && bg < gid) => (bg, bb, bt),
                _ => (gid, born, g.team.as_str()),
            });
        }
        best
    }

    /// Release one script instance (TotalAITeamCap defense eviction).
    /// Records Success-latch weight outcome when `weight_on_drop`.
    pub(super) fn release_group(&mut self, group: u32, battle: &mut Battle) -> bool {
        if group == 0 {
            return false;
        }
        let Some(g) = self.groups.remove(&group) else {
            return false;
        };
        if g.weight_on_drop {
            self.push_team_outcome(g.team.clone(), g.succeeded);
        }
        if !g.done {
            if let Some(c) = self.active_by_team.get_mut(g.team_idx as usize) {
                *c = c.saturating_sub(1);
            }
        }
        if !g.members.is_empty() {
            self.scratch_members.clear();
            for &uid in &g.members {
                if self.unit_group.get(&uid) == Some(&group) {
                    self.scratch_members.push(uid);
                }
            }
            if !self.scratch_members.is_empty() {
                let members = std::mem::take(&mut self.scratch_members);
                battle.script_stop(g.side, &members);
                for &uid in &members {
                    self.unit_group.remove(&uid);
                }
                self.scratch_members = members;
            }
        }
        true
    }

    /// DestroyTeam: stop scripts for members still on this TeamType's groups,
    /// clear bidirectional indices, leave living units on the map.
    pub(super) fn release_team(&mut self, team_id: &str, battle: &mut Battle) {
        let key = normalize(team_id);
        if key.is_empty() || is_none(&key) {
            return;
        }
        self.scratch_ids.clear();
        for (&gid, g) in &self.groups {
            if g.team == key {
                self.scratch_ids.push(gid);
            }
        }
        let ids = std::mem::take(&mut self.scratch_ids);
        for &gid in &ids {
            let Some(g) = self.groups.remove(&gid) else {
                continue;
            };
            // DestroyTeam / forced release: one weight row per instance (Success latch).
            if g.weight_on_drop {
                self.push_team_outcome(g.team.clone(), g.succeeded);
            }
            if !g.done {
                if let Some(c) = self.active_by_team.get_mut(g.team_idx as usize) {
                    *c = c.saturating_sub(1);
                }
            }
            if !g.members.is_empty() {
                // Only members still indexed to this group (not player/other team).
                self.scratch_members.clear();
                for &uid in &g.members {
                    if self.unit_group.get(&uid) == Some(&gid) {
                        self.scratch_members.push(uid);
                    }
                }
                if !self.scratch_members.is_empty() {
                    let members = std::mem::take(&mut self.scratch_members);
                    battle.script_stop(g.side, &members);
                    for &uid in &members {
                        self.unit_group.remove(&uid);
                    }
                    self.scratch_members = members;
                }
            }
        }
        self.scratch_ids = ids;
    }

    pub(super) fn attach(&mut self, group: u32, id: u32) {
        if group == 0 {
            return;
        }
        let Some(g) = self.groups.get(&group) else {
            return;
        };
        if g.done {
            return;
        }
        if let Some(spec) = self.teams.get(&g.team) {
            spec.assign(&mut self.recruitment, id);
        }
        if let Some(prev) = self.unit_group.insert(id, group) {
            if prev == group {
                return;
            }
            if let Some(old) = self.groups.get_mut(&prev) {
                old.members.retain(|&m| m != id);
                old.deploy_retry.retain(|&m| m != id);
            }
        }
        if let Some(g) = self.groups.get_mut(&group) {
            if !g.members.contains(&id) {
                g.members.push(id);
                g.members.sort_unstable();
            }
        }
    }

    pub(super) fn capture_decision(&self, id: u32) -> u8 {
        self.unit_group
            .get(&id)
            .and_then(|i| self.groups.get(i))
            .filter(|g| !g.done)
            .and_then(|g| self.teams.get(&g.team))
            .map_or(0, |team| team.capture_decision)
    }

    pub(super) fn detach(&mut self, ids: &[u32]) {
        for &id in ids {
            let Some(group) = self.unit_group.remove(&id) else {
                continue;
            };
            if let Some(g) = self.groups.get_mut(&group) {
                g.members.retain(|&m| m != id);
                g.deploy_retry.retain(|&m| m != id);
            }
        }
    }

    /// Test / legacy wrapper: building ordinals are empty so type-indexed
    /// building scripts miss rather than invent a target.
    #[cfg(test)]
    pub(super) fn tick(&mut self, battle: &mut Battle, locals: &mut HashMap<u32, bool>) {
        let empty = HashMap::new();
        let empty_by_id: HashMap<i64, String> = HashMap::new();
        let empty_pop: HashMap<String, usize> = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner_by_unit = HashMap::new();
        let mut flashes = super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut fx = ScriptFx {
            owner_by_unit: &mut owner_by_unit,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: battle.tick_count(),
            house_by_id: &empty_by_id,
            house_pop_index: &empty_pop,
            player_keys: &empty_keys,
            ally_keys: &empty_keys,
            deploy: None,
            support: None,
        };
        self.tick_with_targets(battle, locals, &empty, &mut fx);
    }

    pub(super) fn tick_with_targets(
        &mut self,
        battle: &mut Battle,
        locals: &mut HashMap<u32, bool>,
        ordinals: &HashMap<u32, usize>,
        fx: &mut ScriptFx<'_>,
    ) {
        self.prune_members(battle);
        self.tick_iron_pulse(battle);
        self.tick_facility_seeks(battle);
        self.scratch_ids.clear();
        self.scratch_ids
            .extend(self.groups.iter().filter_map(|(&id, group)| {
                (!matches!(group.phase, Phase::AwaitingLanding)).then_some(id)
            }));
        let ids = std::mem::take(&mut self.scratch_ids);
        for &group_id in &ids {
            let mut steps = 0u32;
            while steps < MAX_STEPS_PER_TICK {
                steps = steps.saturating_add(1);
                let cont = self.step_group(group_id, battle, locals, ordinals, fx);
                if !cont {
                    break;
                }
            }
        }
        self.scratch_ids = ids;
        // Natural script end / emptied roster: one AITrigger weight row per instance.
        self.scratch_ids.clear();
        for (&gid, g) in &self.groups {
            if !g.alive() {
                self.scratch_ids.push(gid);
            }
        }
        let doomed = std::mem::take(&mut self.scratch_ids);
        for &gid in &doomed {
            if let Some(g) = self.groups.remove(&gid) {
                if g.weight_on_drop {
                    self.push_team_outcome(g.team, g.succeeded);
                }
            }
        }
        self.scratch_ids = doomed;
        self.scratch_ids.clear();
        self.unit_group
            .retain(|_, gid| self.groups.contains_key(gid));
        self.publish_player_members(battle);
    }

    /// Automatic searches of a unit that the player commands leave harmless
    /// buildings alone. A script that leads the unit lifts that restriction.
    fn publish_player_members(&mut self, battle: &mut Battle) {
        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.unit_group
                .keys()
                .copied()
                .filter(|&id| battle.player_controls(id)),
        );
        self.scratch_ids.sort_unstable();
        battle.set_script_members(&self.scratch_ids);
        self.scratch_ids.clear();
    }

    fn prune_members(&mut self, battle: &Battle) {
        if self.unit_group.is_empty() {
            return;
        }
        let units = battle.units();
        self.scratch_ids.clear();
        for &id in self.unit_group.keys() {
            if battle.is_carried(id) {
                continue;
            }
            let alive = units
                .binary_search_by_key(&id, |u| u.id)
                .ok()
                .is_some_and(|i| units[i].hp > 0);
            if !alive {
                self.scratch_ids.push(id);
            }
        }
        let drop_units = std::mem::take(&mut self.scratch_ids);
        for &id in &drop_units {
            self.truck_eligible.remove(&id);
            self.truck_loaded.remove(&id);
            if let Some(gid) = self.unit_group.remove(&id) {
                if let Some(g) = self.groups.get_mut(&gid) {
                    g.members.retain(|&m| m != id);
                    g.deploy_retry.retain(|&m| m != id);
                }
            }
        }
        self.scratch_ids = drop_units;
        self.scratch_ids.clear();
    }

    /// Begin a line that sends the team at a building. Returns whether one was
    /// found, or `None` when the team is over because nobody is left.
    fn start_building_line(
        &mut self,
        group_id: u32,
        action: Action,
        battle: &Battle,
        side: u8,
        ordinals: &HashMap<u32, usize>,
    ) -> Option<bool> {
        let manned = self.load_members(group_id);
        let g = self.groups.get_mut(&group_id)?;
        if !manned {
            g.done = true;
            return None;
        }
        let target = objectives::choose(
            battle,
            side,
            &self.scratch_members,
            action.kind,
            action.param,
            &self.waypoints,
            ordinals,
        )
        .and_then(|(id, _, _)| Some((id, battle.structure_holder(id)?)));
        if let Some((target, holder)) = target {
            g.phase = Phase::Engaging {
                target,
                holder,
                rest: 0,
            };
        }
        Some(target.is_some())
    }

    /// Fill `scratch_members` from the group; returns false when missing / done / empty.
    fn load_members(&mut self, group_id: u32) -> bool {
        self.scratch_members.clear();
        let Some(g) = self.groups.get(&group_id) else {
            return false;
        };
        if g.done || g.members.is_empty() {
            return false;
        }
        self.scratch_members.extend_from_slice(&g.members);
        true
    }

    /// Fill `scratch_members` with members still indexed to `group_id`
    /// (skips player-taken / remapped units).
    fn load_bound_members(&mut self, group_id: u32) -> bool {
        self.scratch_members.clear();
        let Some(g) = self.groups.get(&group_id) else {
            return false;
        };
        if g.done || g.members.is_empty() {
            return false;
        }
        for &uid in &g.members {
            if self.unit_group.get(&uid) == Some(&group_id) {
                self.scratch_members.push(uid);
            }
        }
        !self.scratch_members.is_empty()
    }

    /// Returns true when another in-frame step may run for this group.
    fn step_group(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        locals: &mut HashMap<u32, bool>,
        ordinals: &HashMap<u32, usize>,
        fx: &mut ScriptFx<'_>,
    ) -> bool {
        // Arrivals already have a manifest. Recruited teams first fill their
        // roster, then gather within the configured radius before line zero.
        if let Some(g) = self.groups.get_mut(&group_id) {
            match g.assembly {
                Assembly::Filling => return false,
                // Membership changed during this visit. Recount before the
                // next visit's gathering orders. The script has its own turn.
                Assembly::Joined => {
                    g.assembly = Assembly::Regroup;
                    return false;
                }
                Assembly::Regroup => {
                    if battle.script_regroup(g.side, &g.members, self.stray) {
                        g.assembly = Assembly::Ready;
                    }
                    return false;
                }
                Assembly::Ready => {}
            }
        }
        // Full reinforcement: one instant load once members exist, before any line.
        let (preload, preload_side) = {
            let Some(g) = self.groups.get(&group_id) else {
                return false;
            };
            (g.preload, g.side)
        };
        if preload && self.load_members(group_id) {
            let members = std::mem::take(&mut self.scratch_members);
            let _ = battle.script_load(preload_side, &members, true);
            self.scratch_members = members;
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.preload = false;
            }
        }

        let (script_idx, index, phase, side, in_transit, has_members, alive) = {
            let Some(g) = self.groups.get(&group_id) else {
                return false;
            };
            (
                g.script,
                g.index,
                g.phase,
                g.side,
                g.in_transit,
                !g.members.is_empty(),
                g.alive(),
            )
        };
        if !alive {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.done = true;
            }
            return false;
        }
        // A casualty or reassignment can leave no field members between
        // consecutive drops. Keep the pending order for the next survivor.
        if !has_members
            && !matches!(
                phase,
                Phase::Ready | Phase::JumpPending { .. } | Phase::Guarding { .. }
            )
        {
            return false;
        }
        let script_len = self
            .scripts
            .get(script_idx)
            .map(|s| s.actions.len())
            .unwrap_or(0);
        if index >= script_len {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.done = true;
            }
            return false;
        }

        match phase {
            Phase::Placed => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Ready;
                }
                return false;
            }
            Phase::JumpPending { index: jump_to } => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = jump_to;
                    g.phase = Phase::Ready;
                }
                return true;
            }
            Phase::Patrolling {
                x,
                y,
                issued,
                contact,
            } => {
                let Some(group) = self.groups.get_mut(&group_id) else {
                    return false;
                };
                let members = &group.members;
                let current = if battle.tick_count().is_multiple_of(self.patrol_scan) {
                    battle.script_patrol_target(
                        side,
                        members,
                        &self.leadership,
                        &mut self.patrol_cell,
                    )
                } else {
                    contact.filter(|&id| target_alive(battle, id))
                };
                if let Some(target) = current {
                    if contact != current || team_all_idle(battle, members) {
                        battle.script_attack(side, members, target);
                    }
                } else if !issued || contact.is_some() {
                    battle.script_move(side, members, x, y);
                } else if !in_transit && team_all_idle(battle, members) {
                    group.index = index.saturating_add(1);
                    group.phase = Phase::Ready;
                    return true;
                }
                group.phase = Phase::Patrolling {
                    x,
                    y,
                    issued: true,
                    contact: current,
                };
                return false;
            }
            Phase::Moving {
                x,
                y,
                waited,
                issued,
            } => {
                if !self.load_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                if self.scripts[script_idx].actions[index].kind == ACT_MOVE_WAYPOINT
                    && !battle.cell_playable(x, y)
                {
                    battle.script_departures(
                        side,
                        &self.scratch_members,
                        (x, y),
                        &mut self.scratch_ids,
                    );
                    if !self.scratch_ids.is_empty() {
                        let departed = std::mem::take(&mut self.scratch_ids);
                        self.detach(&departed);
                        self.scratch_ids = departed;
                        if !self.load_members(group_id) {
                            return false;
                        }
                    }
                }
                // A held member may lose an order in flight or reject it at
                // dispatch. Resume only that member, leaving other paths intact.
                let Some(g) = self.groups.get_mut(&group_id) else {
                    return false;
                };
                if issued {
                    for &id in &g.suspended_movers {
                        if g.members.binary_search(&id).is_ok() && !battle.script_move_suspended(id)
                        {
                            battle.script_move(side, &[id], x, y);
                        }
                    }
                }
                g.suspended_movers.clear();
                g.suspended_movers.extend(
                    g.members
                        .iter()
                        .copied()
                        .filter(|&id| battle.script_move_suspended(id)),
                );
                if issued && !g.suspended_movers.is_empty() {
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let waypoint = self.scripts[script_idx].actions[index].kind == ACT_MOVE_WAYPOINT;
                if !issued
                    && waypoint
                    && !in_transit
                    && members.iter().all(|&id| {
                        battle.is_carried(id)
                            || (battle.script_move_settled(id)
                                && !battle.script_move_suspended(id)
                                && first_living_cell(battle, &[id]) == Some((x, y)))
                    })
                {
                    self.scratch_members = members;
                    g.phase = Phase::JumpPending {
                        index: index.saturating_add(1),
                    };
                    return false;
                }
                if !issued {
                    battle.script_move(side, &members, x, y);
                    self.scratch_members = members;
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Moving {
                            x,
                            y,
                            waited: 0,
                            issued: true,
                        };
                    }
                    return false;
                }
                if (!in_transit && team_all_idle(battle, &members)) || waited >= MOVE_TIMEOUT_TICKS
                {
                    self.scratch_members = members;
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    // Completing a waypoint consumes this visit. Fetch the
                    // successor on the next visit, even for a passive action.
                    return !waypoint;
                }
                self.scratch_members = members;
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Moving {
                        x,
                        y,
                        waited: waited.saturating_add(1),
                        issued: true,
                    };
                }
                return false;
            }
            Phase::Guarding { end_tick } => {
                // Expiry marks the line complete. Fetching another line is
                // a distinct visit, with no new countdown on the successor.
                if battle.tick_count() >= end_tick
                    && let Some(g) = self.groups.get_mut(&group_id)
                {
                    g.phase = Phase::JumpPending {
                        index: index.saturating_add(1),
                    };
                }
                return false;
            }
            Phase::Attacking {
                target,
                waited,
                issued,
            } => match target {
                Some(tid) => {
                    if !target_alive(battle, tid) {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.index = index.saturating_add(1);
                            g.phase = Phase::Ready;
                        }
                        return true;
                    }
                    if !self.load_members(group_id) {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.done = true;
                        }
                        return false;
                    }
                    let members = std::mem::take(&mut self.scratch_members);
                    if !issued {
                        battle.script_attack(side, &members, tid);
                        self.scratch_members = members;
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.phase = Phase::Attacking {
                                target: Some(tid),
                                waited: 0,
                                issued: true,
                            };
                        }
                        return false;
                    }
                    // A waypoint attack holds its object until it is lost. Long
                    // salvos do not inherit the movement timeout.
                    let waypoint =
                        self.scripts[script_idx].actions[index].kind == ACT_ATTACK_WAYPOINT;
                    let idle = team_all_idle(battle, &members);
                    let lost = waypoint && idle && !battle.script_can_attack(side, &members, tid);
                    if idle && !lost {
                        battle.script_attack(side, &members, tid);
                    }
                    self.scratch_members = members;
                    if lost || (!waypoint && waited >= MOVE_TIMEOUT_TICKS) {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.index = index.saturating_add(1);
                            g.phase = Phase::Ready;
                        }
                        return true;
                    }
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Attacking {
                            target: Some(tid),
                            waited: waited.saturating_add(1),
                            issued: true,
                        };
                    }
                    return false;
                }
                None => {
                    if waited >= ATTACK_MISS_WAIT {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.index = index.saturating_add(1);
                            g.phase = Phase::Ready;
                        }
                        return true;
                    }
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Attacking {
                            target: None,
                            waited: waited.saturating_add(1),
                            issued: false,
                        };
                    }
                    return false;
                }
            },
            Phase::Engaging {
                target,
                holder,
                rest,
            } => {
                let manned = self.load_members(group_id);
                let now = battle.structure_holder(target);
                let kept = now.is_some_and(|now| now.same_as(holder));
                if manned && !kept {
                    battle.script_leave_structure(side, &self.scratch_members, target);
                }
                // Members in their seats stay on the team for the lines that follow.
                let more = manned && kept && battle.script_team_ready(&self.scratch_members);
                let rest = if !more || rest > 0 {
                    rest.saturating_sub(1)
                } else if battle.script_engage_structure(side, &self.scratch_members, target) {
                    0
                } else {
                    ENGAGE_RETRY_TICKS
                };
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = if more {
                        Phase::Engaging {
                            target,
                            holder,
                            rest,
                        }
                    } else {
                        Phase::JumpPending {
                            index: index.saturating_add(1),
                        }
                    };
                }
                return false;
            }
            Phase::Assigning { mission, waited } => {
                let next = waited.saturating_add(1);
                if next >= ASSIGN_REFRESH_TICKS {
                    if self.load_bound_members(group_id) {
                        let members = std::mem::take(&mut self.scratch_members);
                        battle.script_assign(side, &members, mission);
                        self.scratch_members = members;
                    }
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Assigning { mission, waited: 0 };
                    }
                } else if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Assigning {
                        mission,
                        waited: next,
                    };
                }
                // Terminal: never advance past AssignMission in-frame.
                return false;
            }
            Phase::Unloading { policy, issued } => {
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.snap_carriers.clear();
                        g.snap_passengers.clear();
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                if !issued {
                    self.snapshot_unload(group_id, battle, &members);
                }
                let empty = battle.script_unload(side, &members);
                self.scratch_members = members;
                if empty {
                    self.apply_unload_policy(group_id, policy);
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                        if g.members.is_empty() {
                            g.done = true;
                            return false;
                        }
                    }
                    return true;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Unloading {
                        policy,
                        issued: true,
                    };
                }
                return false;
            }
            Phase::Loading { waited, issued } => {
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let done = battle.script_load(side, &members, false);
                let timed_out = waited >= LOAD_TIMEOUT_TICKS;
                if timed_out {
                    battle.cancel_boarding(&members);
                }
                self.scratch_members = members;
                if done || timed_out {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    return true;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Loading {
                        waited: if issued { waited.saturating_add(1) } else { 0 },
                        issued: true,
                    };
                }
                return false;
            }
            Phase::WaitingFull => {
                // Member disappearance ends the team (no empty spin on a hollow roster).
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let waiting = battle.script_any_transport_vacancies(&members);
                self.scratch_members = members;
                if waiting {
                    return false;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                return true;
            }
            Phase::Turning => {
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                if team_all_body_idle(battle, &members) {
                    self.scratch_members = members;
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    return true;
                }
                self.scratch_members = members;
                return false;
            }
            Phase::Scattering => {
                // Wait on tracked movers only — no re-draw, no full-group copy.
                let settled = {
                    let Some(g) = self.groups.get(&group_id) else {
                        return false;
                    };
                    scatter_movers_settled(battle, &self.unit_group, group_id, &g.scatter_movers)
                };
                if settled {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.scatter_movers.clear();
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    return true;
                }
                return false;
            }
            Phase::Deploying { waited } => {
                return self.step_deploy_retry(group_id, battle, side, index, waited, fx);
            }
            Phase::ScriptHold | Phase::LineHold => {
                // Parked: ChangeScript Reset / failed indexed replace. No auto line-0;
                // ScriptHold exits only via a separate legitimate start (not wired yet).
                return false;
            }
            Phase::ResumePending => {
                // ChangeTeam WaitTicks(1): next tick enters Ready at line 0.
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = 0;
                    g.phase = Phase::Ready;
                }
                return true;
            }
            Phase::IronWaiting => {
                // Re-enter Ready for the next team tick only (no same-tick spin).
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Ready;
                }
                return false;
            }
            Phase::ChronoPending { advance_at } => {
                if battle.tick_count() < advance_at {
                    return false;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                return true;
            }
            Phase::AwaitingLanding => return false,
            Phase::Ready => {}
        }

        let Some(action) = self
            .scripts
            .get(script_idx)
            .and_then(|s| s.actions.get(index))
            .copied()
        else {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.done = true;
            }
            return false;
        };

        // Team clocks and script control flow do not require an on-map
        // member. Never issue ground orders to passengers still in transit.
        if in_transit
            && !has_members
            && !matches!(
                action.kind,
                ACT_GUARD
                    | ACT_JUMP
                    | ACT_SET_LOCAL
                    | ACT_CLEAR_LOCAL
                    | ACT_SUCCESS
                    | ACT_PLAY_SPEECH
            )
        {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::AwaitingLanding;
            }
            return false;
        }
        match action.kind {
            ACT_MOVE_WAYPOINT | ACT_PATROL => {
                let Some(&(x, y)) = self.waypoints.get(&(action.param.max(0) as u32)) else {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    return true;
                };
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = if action.kind == ACT_PATROL {
                        Phase::Patrolling {
                            x,
                            y,
                            issued: false,
                            contact: None,
                        }
                    } else {
                        Phase::Moving {
                            x,
                            y,
                            waited: 0,
                            issued: false,
                        }
                    };
                }
                true
            }
            ACT_GUARD => {
                let secs = action.param.max(0) as u32;
                let duration = secs.saturating_mul(TICKS_PER_SECOND);
                let end_tick = battle.tick_count().saturating_add(duration);
                if self.load_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    battle.script_stop(side, &members);
                    self.scratch_members = members;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = if duration == 0 {
                        Phase::JumpPending {
                            index: index.saturating_add(1),
                        }
                    } else {
                        Phase::Guarding { end_tick }
                    };
                }
                false
            }
            ACT_JUMP => {
                let dest = action.param.max(1) as usize;
                let next = dest.saturating_sub(1);
                let next = if next == index {
                    index.saturating_add(1)
                } else {
                    next
                };
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::JumpPending { index: next };
                }
                false
            }
            ACT_SET_LOCAL | ACT_CLEAR_LOCAL => {
                let id = action.param.max(0) as u32;
                locals.insert(id, action.kind == ACT_SET_LOCAL);
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                    // A local change must remain observable by triggers before
                    // another line can change it. Retire completed scripts now.
                    g.done = g.index >= self.scripts[script_idx].actions.len();
                }
                false
            }
            ACT_PANIC => self.dispatch_scatter(group_id, battle, side, index, true),
            ACT_SCATTER => self.dispatch_scatter(group_id, battle, side, index, false),
            ACT_UNPANIC => {
                // Unpanic (41): clear infantry panic only; no move; advance same step.
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                for &id in &members {
                    let _ = battle.set_script_panic(side, id, false);
                }
                self.scratch_members = members;
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_FORCE_FACING => {
                // ForceFacing: issue once per member; zero-ROT snaps and may advance
                // same step; positive ROT waits without re-dispatching completed units.
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                battle.script_force_facing(side, &members, action.param);
                let idle = team_all_body_idle(battle, &members);
                self.scratch_members = members;
                if idle {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    return true;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Turning;
                }
                false
            }
            ACT_ATTACK => {
                if !self.load_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let target = pick_quarry_target(battle, side, &members, action.param);
                self.scratch_members = members;
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Attacking {
                        target,
                        waited: 0,
                        issued: false,
                    };
                }
                true
            }
            ACT_ATTACK_WAYPOINT => {
                let named = self.start_building_line(group_id, action, battle, side, ordinals);
                if named == Some(false) {
                    let members = &self.groups[&group_id].members;
                    let target = u32::try_from(action.param)
                        .ok()
                        .and_then(|wp| self.waypoints.get(&wp))
                        .and_then(|&(x, y)| battle.script_waypoint_target(side, members, x, y));
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Attacking {
                            target,
                            waited: 0,
                            issued: false,
                        };
                    }
                }
                named.is_some()
            }
            ACT_ASSIGN_MISSION => {
                // Terminal mission line: enter Assigning and never skip ahead.
                let mission = action.param;
                if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    battle.script_assign(side, &members, mission);
                    self.scratch_members = members;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Assigning { mission, waited: 0 };
                }
                false
            }
            ACT_UNLOAD => {
                let policy = action.param.clamp(0, 3) as u8;
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Unloading {
                        policy,
                        issued: false,
                    };
                }
                true
            }
            ACT_DEPLOY => self.dispatch_deploy(group_id, battle, side, index, fx),
            ACT_LOAD => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::Loading {
                        waited: 0,
                        issued: false,
                    };
                }
                true
            }
            ACT_WAIT_FULL => {
                // Vacancy poll: hold while any bound carrier still has seats.
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let waiting = battle.script_any_transport_vacancies(&members);
                self.scratch_members = members;
                if waiting {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::WaitingFull;
                    }
                    return false;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_TRUCK_LOAD => {
                self.apply_truck_flag(group_id, battle, true);
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_TRUCK_UNLOAD => {
                self.apply_truck_flag(group_id, battle, false);
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_DELETE_TEAM => {
                if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    battle.script_delete(side, &members);
                    for &uid in &members {
                        self.unit_group.remove(&uid);
                        self.truck_eligible.remove(&uid);
                        self.truck_loaded.remove(&uid);
                    }
                    self.scratch_members = members;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.members.clear();
                    g.done = true;
                }
                false
            }
            // Success: latch aiSucceeded; weight feedback on release / cleanup.
            // Mission drains via `take_team_outcomes` → `record_team_outcome`.
            ACT_SUCCESS => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.succeeded = true;
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                false
            }
            ACT_CHANGE_SCRIPT => {
                self.apply_change_script(group_id, action.param, battle, side);
                false
            }
            ACT_CHANGE_TEAM => {
                self.apply_change_team(group_id, action.param, battle, side);
                false
            }
            ACT_CHANGE_HOUSE => {
                // Real campaign house transfer: scenario_transfer + owner register.
                // Do not detach_orders (finish_transfer would unload this script).
                // Same owner / invalid house id still advances so the line completes
                // and frees TeamType.Max on the final line for continuous replacements.
                self.apply_change_house(group_id, action.param, battle, fx);
                true
            }
            ACT_CENTER_VIEW => {
                if self.load_bound_members(group_id)
                    && let Some((id, _, _)) = team_leader(battle, &self.scratch_members)
                    && let Some((position, _)) = battle.surface_position(id)
                {
                    fx.push_camera_cue(action.param, position);
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_FLASH => {
                // Instance members only (not other same-TeamType groups); fog-safe
                // flash_until, never a hidden-unit coordinate array cue.
                // Param 0: one click pulse via snapshot (exclusive end tick+1), not map
                // 104/131 positive-duration flash. Positive param keeps authored length.
                if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    self.scratch_ids.clear();
                    {
                        let units = battle.units();
                        for &uid in &members {
                            if battle.is_carried(uid) {
                                continue;
                            }
                            let alive = units
                                .binary_search_by_key(&uid, |u| u.id)
                                .ok()
                                .is_some_and(|i| units[i].hp > 0);
                            if alive {
                                self.scratch_ids.push(uid);
                            }
                        }
                    }
                    if action.param >= 0 {
                        let duration = if action.param > 0 {
                            action.param as u32
                        } else {
                            1
                        };
                        let ids = std::mem::take(&mut self.scratch_ids);
                        fx.flashes.flash_ids(&ids, fx.tick, duration);
                        self.scratch_ids = ids;
                    }
                    self.scratch_members = members;
                    self.scratch_ids.clear();
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_ATTACK_ENEMY_BUILDING | ACT_ATTACK_BUILDING_WP => {
                match self.start_building_line(group_id, action, battle, side, ordinals) {
                    Some(true) => true,
                    // A line without a target still takes its visit.
                    Some(false) => {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.phase = Phase::JumpPending {
                                index: index.saturating_add(1),
                            };
                        }
                        false
                    }
                    None => false,
                }
            }
            ACT_FOLLOW_FRIENDLIES | ACT_SCOUT => {
                // Per-member destinations (native Follow/Scout MoveTask per unit).
                if !self.load_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let owners = if action.kind == ACT_FOLLOW_FRIENDLIES {
                    Some(&*fx.owner_by_unit)
                } else {
                    None
                };
                let mut any = false;
                let mut anchor = (0i32, 0i32);
                for &id in &members {
                    let one = [id];
                    let dest = objectives::choose_with_owners(
                        battle,
                        side,
                        &one,
                        action.kind,
                        action.param,
                        &self.waypoints,
                        ordinals,
                        owners,
                    )
                    .map(|(_, x, y)| (x, y));
                    if let Some((x, y)) = dest {
                        battle.script_move(side, &[id], x, y);
                        if !any {
                            anchor = (x, y);
                        }
                        any = true;
                    }
                }
                self.scratch_members = members;
                if any {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Moving {
                            x: anchor.0,
                            y: anchor.1,
                            waited: 0,
                            issued: true,
                        };
                    }
                    false
                } else {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    true
                }
            }
            ACT_MOVE_ENEMY_BUILDING
            | ACT_GATHER_ENEMY
            | ACT_GATHER_BASE
            | ACT_MOVE_OWN_BUILDING => {
                if !self.load_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let dest = objectives::choose_with_owners(
                    battle,
                    side,
                    &members,
                    action.kind,
                    action.param,
                    &self.waypoints,
                    ordinals,
                    None,
                )
                .map(|(_, x, y)| (x, y));
                self.scratch_members = members;
                match dest {
                    Some((x, y)) => {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.phase = Phase::Moving {
                                x,
                                y,
                                waited: 0,
                                issued: false,
                            };
                        }
                        true
                    }
                    None => {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.index = index.saturating_add(1);
                            g.phase = Phase::Ready;
                        }
                        true
                    }
                }
            }
            ACT_ENTER_NEAREST => {
                self.apply_enter_nearest(group_id, battle, side, fx);
                false
            }
            ACT_ENTER_GRINDER
            | ACT_ENTER_TANK_BUNKER
            | ACT_ENTER_BIO_REACTOR
            | ACT_ENTER_BATTLE_BUNKER => {
                self.apply_facility_enter(group_id, battle, side, action.kind, fx);
                false
            }
            ACT_IDLE_ANIM => {
                if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    battle.script_idle_anim(side, &members);
                    self.scratch_members = members;
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_MOVE_TO_SHROUD => {
                // Team-wide shroud escape: every survivor gets its own boundary cell.
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let mut any = false;
                let mut anchor = (0i32, 0i32);
                for &id in &members {
                    if let Some((x, y)) = battle.script_shroud_escape(id) {
                        battle.script_move(side, &[id], x, y);
                        if !any {
                            anchor = (x, y);
                        }
                        any = true;
                    }
                }
                self.scratch_members = members;
                if any {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::Moving {
                            x: anchor.0,
                            y: anchor.1,
                            waited: 0,
                            issued: true,
                        };
                    }
                    false
                } else {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    true
                }
            }
            ACT_PLAY_SPEECH => {
                // Leader-once indexed speech cue (DialogList index as value).
                fx.push_cue(19, action.param.max(0).to_string(), None, (0, 0));
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_PLAY_SOUND => {
                let cell = if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    let cell = first_living_cell(battle, &members);
                    self.scratch_members = members;
                    cell
                } else {
                    None
                };
                fx.push_cue(99, action.param.max(0).to_string(), cell, (0, 0));
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_FIRE_SALE => {
                // Leader-once: queue house FireSale for Mission → WorldEffect.
                if let Some(h) = self.leader_house_name(group_id, fx) {
                    if !self.pending_fire_sales.iter().any(|n| n == &h) {
                        self.pending_fire_sales.push(h);
                    }
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_PLAY_ANIM => {
                let cell = if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    let cell = first_living_cell(battle, &members);
                    self.scratch_members = members;
                    cell
                } else {
                    None
                };
                fx.push_cue(41, action.param.max(0).to_string(), cell, (0, 0));
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            ACT_BEGIN_PRODUCTION => self.apply_begin_production(group_id, fx),
            ACT_IRON_CURTAIN => self.apply_iron_curtain(group_id, battle, side, fx),
            ACT_CHRONO_ATTACK_BUILDING | ACT_CHRONO_ATTACK => self.apply_chrono(
                group_id,
                battle,
                side,
                action.kind,
                action.param,
                ordinals,
                fx,
            ),
            _ => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
        }
    }

    /// ChangeScript (17): replace ScriptTypes by list index; clear pending; hold until a
    /// separate legitimate script start (not the next tick).
    ///
    /// Index is the `[ScriptTypes]` list order stored in `scripts` (not HashMap walk order).
    /// TODO(compat): AI-catalog / TeamType.Script-first identity merge for ByIndex operands
    /// is not applied here; campaign map `[ScriptTypes]` order only until that catalog lands.
    /// TODO(compat): upper-layer Advance / runScript that exits [`Phase::ScriptHold`] is not
    /// wired; hold persists. `start_arrival` / `attach` open new Ready groups and are not a
    /// resume signal for an existing ScriptHold instance.
    fn apply_change_script(&mut self, group_id: u32, param: i32, battle: &mut Battle, side: u8) {
        if param < 0 || (param as usize) >= self.scripts.len() {
            // Illegal index: retain script position; do not re-dispatch this line.
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        }
        let script = param as usize;
        // Clear pending mission orders so prior callbacks cannot consume line 0.
        if self.load_members(group_id) {
            let members = std::mem::take(&mut self.scratch_members);
            battle.script_stop(side, &members);
            self.scratch_members = members;
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.script = script;
            g.index = 0;
            g.phase = Phase::ScriptHold;
            g.preload = false;
            g.snap_carriers.clear();
            g.snap_passengers.clear();
            g.scatter_movers.clear();
            g.deploy_retry.clear();
        }
    }

    /// Deploy (9): issue once per actionable bound member in stable roster order.
    /// Infantry toggles stance once per line; vehicles use `fx.deploy` when present.
    /// Some(true) unbinds; Some(false) enters a failure-only retry wait; None skips.
    /// TODO(compat): deployToLand / LandDeploymentTask is not modelled — no fake branch.
    fn dispatch_deploy(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        index: usize,
        fx: &mut ScriptFx<'_>,
    ) -> bool {
        if !self.load_bound_members(group_id) {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.deploy_retry.clear();
                g.done = true;
            }
            return false;
        }
        let members = std::mem::take(&mut self.scratch_members);
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.deploy_retry.clear();
        }
        // Reuse scratch_ids as the morph-success detach buffer (no third Vec).
        self.scratch_ids.clear();
        for &id in &members {
            if !deploy_member_actionable(battle, side, &self.unit_group, group_id, id) {
                continue;
            }
            let kind = {
                let units = battle.units();
                match units.binary_search_by_key(&id, |u| u.id) {
                    Ok(i) => units[i].kind,
                    Err(_) => continue,
                }
            };
            if kind == KIND_INFANTRY {
                // One toggle per infantry per Deploy line — never re-issued on vehicle retry.
                let _ = battle.script_toggle_stance(side, id);
                continue;
            }
            if kind != KIND_TANK {
                continue;
            }
            // Vehicle DeploysInto morph only when the outer layer supplied context.
            let Some(ctx) = fx.deploy.as_mut() else {
                // No deploy context: lack of capability must not block continuation.
                continue;
            };
            match ctx.attempt(battle, side, id) {
                None => {}
                Some(true) => self.scratch_ids.push(id),
                Some(false) => {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.deploy_retry.push(id);
                    }
                }
            }
        }
        let detach = std::mem::take(&mut self.scratch_ids);
        if !detach.is_empty() {
            self.detach(&detach);
        }
        self.scratch_ids = detach;
        self.scratch_ids.clear();
        self.scratch_members = members;

        let has_retry = self
            .groups
            .get(&group_id)
            .is_some_and(|g| !g.deploy_retry.is_empty());
        if has_retry {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::Deploying { waited: 0 };
            }
            return false;
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.deploy_retry.clear();
            g.index = index.saturating_add(1);
            g.phase = Phase::Ready;
            if g.members.is_empty() {
                g.done = true;
                return false;
            }
        }
        true
    }

    /// Cross-tick Deploy refusal wait: scrub dead/unbound ids, then retry failures only.
    fn step_deploy_retry(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        index: usize,
        waited: u32,
        fx: &mut ScriptFx<'_>,
    ) -> bool {
        self.scrub_deploy_retry(group_id, battle, side);
        let empty = self
            .groups
            .get(&group_id)
            .is_none_or(|g| g.deploy_retry.is_empty());
        if empty {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.deploy_retry.clear();
                g.index = index.saturating_add(1);
                g.phase = Phase::Ready;
                if g.members.is_empty() {
                    g.done = true;
                    return false;
                }
            }
            return true;
        }
        let next = waited.saturating_add(1);
        // TODO(compat): aiTriggerDifficulty lobby path uses 1-tick waits; campaign keeps 15.
        if next < DEPLOY_RETRY_TICKS {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::Deploying { waited: next };
            }
            return false;
        }

        let retry = {
            let Some(g) = self.groups.get_mut(&group_id) else {
                return false;
            };
            std::mem::take(&mut g.deploy_retry)
        };
        self.scratch_ids.clear();
        for &id in &retry {
            if !deploy_member_actionable(battle, side, &self.unit_group, group_id, id) {
                continue;
            }
            let Some(ctx) = fx.deploy.as_mut() else {
                // Context dropped mid-wait: treat as no capability and drop the id.
                continue;
            };
            match ctx.attempt(battle, side, id) {
                None => {}
                Some(true) => self.scratch_ids.push(id),
                Some(false) => {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.deploy_retry.push(id);
                    }
                }
            }
        }
        let detach = std::mem::take(&mut self.scratch_ids);
        if !detach.is_empty() {
            self.detach(&detach);
        }
        self.scratch_ids = detach;
        self.scratch_ids.clear();
        // Reclaim the taken retry allocation.
        self.scratch_members = retry;
        self.scratch_members.clear();

        let has_retry = self
            .groups
            .get(&group_id)
            .is_some_and(|g| !g.deploy_retry.is_empty());
        if has_retry {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::Deploying { waited: 0 };
            }
            return false;
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.deploy_retry.clear();
            g.index = index.saturating_add(1);
            g.phase = Phase::Ready;
            if g.members.is_empty() {
                g.done = true;
                return false;
            }
        }
        true
    }

    /// Drop Deploy retry ids that left the group, died, changed side, or boarded.
    fn scrub_deploy_retry(&mut self, group_id: u32, battle: &Battle, side: u8) {
        let mut retry = {
            let Some(g) = self.groups.get_mut(&group_id) else {
                return;
            };
            if g.deploy_retry.is_empty() {
                return;
            }
            std::mem::take(&mut g.deploy_retry)
        };
        retry.retain(|&id| {
            if self.unit_group.get(&id) != Some(&group_id) {
                return false;
            }
            if battle.is_carried(id) {
                return false;
            }
            let units = battle.units();
            units
                .binary_search_by_key(&id, |u| u.id)
                .ok()
                .is_some_and(|i| units[i].hp > 0 && units[i].side == side)
        });
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.deploy_retry = retry;
        }
    }

    /// Panic (19) / Scatter (21): infantry panic (19 only), then one scatter draw per
    /// bound member in stable roster order. Tracks successful movers; waits without
    /// re-picking. Empty / all-settled issue advances the same step (no forced delay).
    fn dispatch_scatter(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        index: usize,
        set_panic: bool,
    ) -> bool {
        if !self.load_bound_members(group_id) {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.scatter_movers.clear();
                g.done = true;
            }
            return false;
        }
        let members = std::mem::take(&mut self.scratch_members);
        if set_panic {
            for &id in &members {
                let _ = battle.set_script_panic(side, id, true);
            }
        }
        // Write successes straight into the group buffer — tick_with_targets already
        // took scratch_ids, so a side buffer here would be copied then dropped.
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.scatter_movers.clear();
        }
        for &id in &members {
            let ok = battle.script_scatter_one(side, id, &mut |upper| self.rng.pick(upper));
            if ok {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.scatter_movers.push(id);
                }
            }
        }
        let settled = {
            let Some(g) = self.groups.get(&group_id) else {
                self.scratch_members = members;
                return false;
            };
            scatter_movers_settled(battle, &self.unit_group, group_id, &g.scatter_movers)
        };
        self.scratch_members = members;
        if settled {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.scatter_movers.clear();
                g.index = index.saturating_add(1);
                g.phase = Phase::Ready;
            }
            return true;
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.phase = Phase::Scattering;
        }
        false
    }

    /// ChangeHouse (20): transfer bound living members to the House id when it
    /// resolves and differs from the current owner. Keeps script membership and
    /// advances so a one-line ChangeHouse still releases the instance.
    fn apply_change_house(
        &mut self,
        group_id: u32,
        param: i32,
        battle: &mut Battle,
        fx: &mut ScriptFx<'_>,
    ) {
        let resolved = fx.resolve_house(param as i64);

        if let Some((slot, new_side)) = resolved {
            self.scratch_ids.clear();
            if self.load_bound_members(group_id) {
                let members = std::mem::take(&mut self.scratch_members);
                {
                    let units = battle.units();
                    for &uid in &members {
                        let alive = units
                            .binary_search_by_key(&uid, |u| u.id)
                            .ok()
                            .is_some_and(|i| units[i].hp > 0);
                        if !alive {
                            continue;
                        }
                        // Exact House identity: same side + different House still transfers.
                        if fx.owner_by_unit.get(&uid).copied() == Some(slot) {
                            continue;
                        }
                        self.scratch_ids.push(uid);
                    }
                }
                if !self.scratch_ids.is_empty() {
                    let ids = std::mem::take(&mut self.scratch_ids);
                    // scenario_transfer clears stale orders; do not detach script binding.
                    let transferred = battle.scenario_transfer(&ids, new_side);
                    for &id in &transferred {
                        // OwnerChanged only when a prior House was registered and differs.
                        let differed = fx
                            .owner_by_unit
                            .get(&id)
                            .copied()
                            .is_some_and(|old| old != slot);
                        // Owner register without detach_orders (keeps script binding).
                        fx.owner_by_unit.insert(id, slot);
                        battle.assign_mission_house(id, slot as u32);
                        if differed {
                            battle.record_campaign_event(CampaignEvent::OwnerChanged { id });
                        }
                    }
                    if !transferred.is_empty() {
                        if let Some(g) = self.groups.get_mut(&group_id) {
                            g.side = new_side;
                        }
                    }
                    self.scratch_ids = ids;
                }
                self.scratch_members = members;
            }
            self.scratch_ids.clear();
        }

        if let Some(g) = self.groups.get_mut(&group_id) {
            g.index = g.index.saturating_add(1);
            g.phase = Phase::Ready;
        }
    }

    /// EnterNearestOccupiableBuilding (64): each living member independently picks a
    /// globally admissible shelter by foundation-center distance (larger id wins ties),
    /// issues a real walk-in garrison order, and detaches on success. Members without a
    /// target cancel prior orders, wait one tick, then continue to the next line. An
    /// emptied instance releases TeamType.Max.
    ///
    /// TODO(compat): YR Ready/warp/playfield gates, morph/deploy-before-enter, and exact
    /// native height in rescue coords are not modelled; the house is checked when the
    /// order is given and at the door only the side.
    fn apply_enter_nearest(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        fx: &mut ScriptFx<'_>,
    ) {
        if !self.load_bound_members(group_id) {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.done = true;
            }
            return;
        }
        let members = std::mem::take(&mut self.scratch_members);
        self.scratch_ids.clear();
        // Reuse emptied scratch_members as the remain buffer (no third Vec).
        for &uid in &members {
            let alive = {
                let units = battle.units();
                units
                    .binary_search_by_key(&uid, |u| u.id)
                    .ok()
                    .is_some_and(|i| units[i].hp > 0)
            };
            if !alive || battle.is_carried(uid) {
                continue;
            }
            match find_nearest_occupiable(battle, uid) {
                Some(target) if battle.script_enter_shelter(uid, target) => {
                    self.scratch_ids.push(uid);
                }
                _ => {
                    self.scratch_members.push(uid);
                }
            }
        }
        let entered = std::mem::take(&mut self.scratch_ids);
        let mut remain = std::mem::take(&mut self.scratch_members);
        if !entered.is_empty() {
            self.detach(&entered);
        }
        // Return scratch_ids after take so capacity is not discarded.
        self.scratch_ids = entered;
        self.scratch_ids.clear();
        self.scratch_members = members;

        if remain.is_empty() {
            if let Some(g) = self.groups.get_mut(&group_id) {
                if g.members.is_empty() {
                    g.done = true;
                } else {
                    // Detached successes only; advance past this line for any stray binds.
                    g.index = g.index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
            }
            // Reclaim empty remain alloc into scratch_ids.
            self.scratch_ids.append(&mut remain);
            self.scratch_ids.clear();
            return;
        }

        // No target: cancel old commands (clears garrison_target via script_stop).
        battle.script_stop(side, &remain);
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.phase = Phase::JumpPending {
                index: g.index.saturating_add(1),
            };
        }
        // Reclaim remain alloc into scratch_ids after stop consumes the ids.
        self.scratch_ids.append(&mut remain);
        self.scratch_ids.clear();
    }

    /// ChangeTeam (18): replace TeamTypes by list index; transfer living same-side members.
    fn apply_change_team(&mut self, group_id: u32, param: i32, battle: &mut Battle, side: u8) {
        if param < 0 || (param as usize) >= self.team_order.len() {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        }
        let team_key = self.team_order[param as usize].clone();
        let Some(team_ref) = self.teams.get(&team_key).cloned() else {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        };
        let Some(script) = team_ref.script else {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        };
        if self
            .scripts
            .get(script)
            .is_none_or(|s| s.actions.is_empty())
        {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        }
        if self.next_group == 0 {
            if let Some(g) = self.groups.get_mut(&group_id) {
                g.phase = Phase::LineHold;
            }
            return;
        }

        // Snapshot roster before releasing the old instance.
        self.scratch_members.clear();
        if let Some(g) = self.groups.get(&group_id) {
            for &uid in &g.members {
                if self.unit_group.get(&uid) == Some(&group_id) {
                    self.scratch_members.push(uid);
                }
            }
        }
        let mut members = std::mem::take(&mut self.scratch_members);
        // Transfer in reverse encounter order (Add_Member walks reverse).
        members.reverse();
        battle.script_stop(side, &members);

        // Drop dead / wrong-side members. TaskForce name slots are not available
        // on Battle::Unit, so type-count filtering is deferred.
        // TODO(compat): replaceTeamInstance TaskForce slot / object-name acceptance,
        // canAddTeamMember gates, and formingFromChangeTeam recruitment until unit
        // type identity is visible to this interpreter.
        {
            let units = battle.units();
            members.retain(|&uid| {
                units
                    .binary_search_by_key(&uid, |u| u.id)
                    .ok()
                    .is_some_and(|i| units[i].hp > 0 && units[i].side == side)
            });
        }

        for &uid in &members {
            self.unit_group.remove(&uid);
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            if !g.done {
                if let Some(c) = self.active_by_team.get_mut(g.team_idx as usize) {
                    *c = c.saturating_sub(1);
                }
            }
            g.members.clear();
            g.done = true;
            // ChangeTeam handoff is not an AITrigger success/failure event.
            g.weight_on_drop = false;
            g.phase = Phase::LineHold;
            g.snap_carriers.clear();
            g.snap_passengers.clear();
            g.scatter_movers.clear();
            g.deploy_retry.clear();
        }

        let new_id = self.next_group;
        self.next_group = self.next_group.checked_add(1).unwrap_or(0);
        // Restore forward member order for stable flash / bind lists.
        members.reverse();
        members.sort_unstable();
        for &uid in &members {
            self.unit_group.insert(uid, new_id);
            team_ref.assign(&mut self.recruitment, uid);
        }
        let team_idx = team_ref.idx;
        self.groups.insert(
            new_id,
            Group {
                assembly: Assembly::Ready,
                team: team_key,
                team_idx,
                side,
                script,
                index: 0,
                phase: Phase::ResumePending,
                members,
                done: false,
                preload: false,
                in_transit: false,
                snap_carriers: Vec::new(),
                snap_passengers: Vec::new(),
                scatter_movers: Vec::new(),
                deploy_retry: Vec::new(),
                suspended_movers: Vec::new(),
                succeeded: false,
                weight_on_drop: true,
                born_seq: 0,
            },
        );
        if let Some(c) = self.active_by_team.get_mut(team_idx as usize) {
            *c = c.saturating_add(1);
        }
        self.scratch_members.clear();
    }

    /// Capture carriers and cabin members for unload policy once boarding ends.
    fn snapshot_unload(&mut self, group_id: u32, battle: &Battle, members: &[u32]) {
        let Some(g) = self.groups.get_mut(&group_id) else {
            return;
        };
        g.snap_carriers.clear();
        g.snap_passengers.clear();
        for &id in members {
            if battle.script_carrier(id) {
                g.snap_carriers.push(id);
            }
            if battle.is_carried(id) {
                g.snap_passengers.push(id);
            }
        }
    }

    /// Detach snapshotted members per unload policy bits (0 keep all, 1 passengers,
    /// 2 transports, 3 both). Detach only — units stay on the map.
    fn apply_unload_policy(&mut self, group_id: u32, policy: u8) {
        let (carriers, passengers) = {
            let Some(g) = self.groups.get_mut(&group_id) else {
                return;
            };
            (
                std::mem::take(&mut g.snap_carriers),
                std::mem::take(&mut g.snap_passengers),
            )
        };
        self.scratch_members.clear();
        if policy & 1 != 0 {
            for &id in &passengers {
                if self.unit_group.get(&id) == Some(&group_id) {
                    self.scratch_members.push(id);
                }
            }
        }
        if policy & 2 != 0 {
            for &id in &carriers {
                if self.unit_group.get(&id) == Some(&group_id) {
                    self.scratch_members.push(id);
                }
            }
        }
        let drop = std::mem::take(&mut self.scratch_members);
        if !drop.is_empty() {
            self.detach(&drop);
        }
        self.scratch_members = drop;
        self.scratch_members.clear();
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.snap_carriers = carriers;
            g.snap_carriers.clear();
            g.snap_passengers = passengers;
            g.snap_passengers.clear();
        }
    }

    /// TruckLoad (45) / TruckUnload (44): flip loaded imagery for eligible living tanks.
    ///
    /// Eligibility is the explicit TRUCKA/TRUCKB id set from [`Self::mark_truck_eligible`].
    fn apply_truck_flag(&mut self, group_id: u32, battle: &Battle, loaded: bool) {
        if !self.load_bound_members(group_id) {
            return;
        }
        let members = std::mem::take(&mut self.scratch_members);
        let units = battle.units();
        for &id in &members {
            if !self.truck_eligible.contains(&id) {
                continue;
            }
            let Ok(i) = units.binary_search_by_key(&id, |u| u.id) else {
                continue;
            };
            let u = units[i];
            if u.hp <= 0 || u.kind != KIND_TANK {
                continue;
            }
            if loaded {
                self.truck_loaded.insert(id);
            } else {
                self.truck_loaded.remove(&id);
            }
        }
        self.scratch_members = members;
    }

    /// Resolve leader house name for FireSale (30).
    fn leader_house_name(&self, group_id: u32, fx: &ScriptFx<'_>) -> Option<String> {
        let slot = {
            let g = self.groups.get(&group_id)?;
            let mut found: Option<usize> = None;
            for &id in &g.members {
                if self.unit_group.get(&id) != Some(&group_id) {
                    continue;
                }
                if let Some(&s) = fx.owner_by_unit.get(&id) {
                    found = Some(s);
                    break;
                }
            }
            found?
        };
        for (name, &idx) in fx.house_pop_index {
            if idx == slot {
                return Some(name.clone());
            }
        }
        None
    }
}

/// Pick the nearest admissible shelter for script 64. One roster pass; scalar best only.
fn find_nearest_occupiable(battle: &Battle, unit_id: u32) -> Option<u32> {
    let units = battle.units();
    let ui = units.binary_search_by_key(&unit_id, |u| u.id).ok()?;
    if units[ui].hp <= 0 {
        return None;
    }
    let origin = rescue_center(battle, &units[ui]);
    let mut best_id: Option<u32> = None;
    let mut best_dist = u32::MAX;
    for b in units {
        if b.hp <= 0 || b.kind != KIND_BASE || b.id == unit_id {
            continue;
        }
        if !battle.script_shelter_open(unit_id, b.id) {
            continue;
        }
        let dist = native_team_distance(origin, rescue_center(battle, b));
        let take = match best_id {
            None => true,
            Some(cur) => dist < best_dist || (dist == best_dist && b.id > cur),
        };
        if take {
            best_id = Some(b.id);
            best_dist = dist;
        }
    }
    best_id
}

/// Foundation / cell center in leptons: `x*256 + w*128` (Building center offset +
/// tile origin). Infantry uses the same 1×1 cell-center formula.
/// TODO(compat): terrain height (*104 tile height) and infantry subcell offsets
/// are not modelled; replace when nativeRescueObjectCoords height/subcell land.
pub(super) fn rescue_center(battle: &Battle, u: &rera21_sim::battle::Unit) -> (i32, i32, i32) {
    let (w, h) = if u.kind == KIND_BASE {
        battle.structure_size(u.id).unwrap_or((1, 1))
    } else {
        (1, 1)
    };
    let cx =
        u.x.saturating_mul(256)
            .saturating_add(w.saturating_mul(128));
    let cy =
        u.y.saturating_mul(256)
            .saturating_add(h.saturating_mul(128));
    (cx, cy, 0)
}

pub(super) fn native_team_distance(from: (i32, i32, i32), to: (i32, i32, i32)) -> u32 {
    let dx = i64::from(to.0).saturating_sub(i64::from(from.0));
    let dy = i64::from(to.1).saturating_sub(i64::from(from.1));
    let dz = i64::from(to.2).saturating_sub(i64::from(from.2));
    let sq = dx
        .saturating_mul(dx)
        .saturating_add(dy.saturating_mul(dy))
        .saturating_add(dz.saturating_mul(dz));
    if sq <= 0 {
        return 0;
    }
    // TODO(compat): nativeSqrtApprox (float-bit chopped root) not modelled;
    // std integer isqrt until the approx table/bit path is wired.
    (sq as u64).isqrt() as u32
}

fn team_all_idle(battle: &Battle, members: &[u32]) -> bool {
    if members.is_empty() {
        return false;
    }
    for &id in members {
        if battle.is_carried(id) {
            continue;
        }
        if !battle.script_move_settled(id) {
            return false;
        }
    }
    // Cabin-only members are ignored so move / attack lines are not stuck.
    true
}

fn team_all_body_idle(battle: &Battle, members: &[u32]) -> bool {
    if members.is_empty() {
        return false;
    }
    for &id in members {
        if battle.is_carried(id) {
            continue;
        }
        if !battle.body_turn_idle(id) {
            return false;
        }
    }
    true
}

/// True when every still-bound scatter mover has finished this move / stride cool.
///
/// Uses `Battle::script_scatter_pending`: missing, dead, and boarded (off the
/// sorted active roster) clear without a cargo scan; auto Guard / Attack after
/// the last stride must not keep the line waiting. Detached / taken-over ids are
/// skipped via `unit_group`. Scale-0 (no stride) waits only while Move remains.
/// Living, same-side, still-bound, not-carried member eligible for a Deploy order.
fn deploy_member_actionable(
    battle: &Battle,
    side: u8,
    unit_group: &HashMap<u32, u32>,
    group_id: u32,
    id: u32,
) -> bool {
    if unit_group.get(&id) != Some(&group_id) {
        return false;
    }
    if battle.is_carried(id) {
        return false;
    }
    let units = battle.units();
    let Ok(i) = units.binary_search_by_key(&id, |u| u.id) else {
        return false;
    };
    units[i].hp > 0 && units[i].side == side
}

fn scatter_movers_settled(
    battle: &Battle,
    unit_group: &HashMap<u32, u32>,
    group_id: u32,
    movers: &[u32],
) -> bool {
    for &id in movers {
        if unit_group.get(&id) != Some(&group_id) {
            continue;
        }
        if battle.script_scatter_pending(id) {
            return false;
        }
    }
    true
}

fn target_alive(battle: &Battle, id: u32) -> bool {
    let units = battle.units();
    units
        .binary_search_by_key(&id, |u| u.id)
        .is_ok_and(|i| units[i].hp > 0)
}

fn quarry_matches(kind: u8, quarry: i32) -> bool {
    match quarry {
        0 | 1 | 8 => true,
        2 | 6 | 7 | 9 | 10 | 11 => kind == KIND_BASE,
        3 | 5 => kind == KIND_TANK,
        4 => kind == KIND_INFANTRY,
        _ => true,
    }
}

pub(super) fn pick_quarry_target(
    battle: &Battle,
    side: u8,
    members: &[u32],
    quarry: i32,
) -> Option<u32> {
    let (ox, oy) = team_anchor(battle, members);
    let mut best: Option<(i64, u32)> = None;
    for u in battle.units() {
        if u.hp <= 0 || !quarry_matches(u.kind, quarry) {
            continue;
        }
        let dx = i64::from(u.x) - i64::from(ox);
        let dy = i64::from(u.y) - i64::from(oy);
        let dist = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
        // Display sides can group unrelated houses. Check the same directed
        // relations and weapon eligibility that issuing the order will use.
        let rank = (dist, u.id);
        if best.is_none_or(|current| rank < current)
            && battle.script_can_attack(side, members, u.id)
        {
            best = Some(rank);
        }
    }
    best.map(|(_, id)| id)
}

pub(super) fn team_anchor(battle: &Battle, members: &[u32]) -> (i32, i32) {
    first_living_cell(battle, members).unwrap_or((0, 0))
}

/// Cell of the first living on-map member (CenterViewOnTeam leader tile).
fn first_living_cell(battle: &Battle, members: &[u32]) -> Option<(i32, i32)> {
    team_leader(battle, members).map(|(_, x, y)| (x, y))
}

/// First living on-map member, as `(id, x, y)`. The team acts for its house.
pub(super) fn team_leader(battle: &Battle, members: &[u32]) -> Option<(u32, i32, i32)> {
    let units = battle.units();
    for &id in members {
        if battle.is_carried(id) {
            continue;
        }
        if let Ok(i) = units.binary_search_by_key(&id, |u| u.id) {
            if units[i].hp > 0 {
                return Some((id, units[i].x, units[i].y));
            }
        }
    }
    None
}

struct SectionIndex<'a> {
    map: HashMap<String, &'a [(String, String)]>,
}

impl<'a> SectionIndex<'a> {
    fn new(sections: &'a super::Sections) -> Self {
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

fn read_scripts(index: &SectionIndex<'_>) -> (Vec<ScriptDef>, HashMap<String, usize>) {
    let mut scripts = Vec::new();
    let mut ids = HashMap::new();
    let Some(list) = index.get("ScriptTypes") else {
        return (scripts, ids);
    };
    for (_, id) in list {
        let id = id.trim();
        if id.is_empty() || is_none(id) {
            continue;
        }
        let key = normalize(id);
        if ids.contains_key(&key) {
            continue;
        }
        let actions = index.get(id).map(read_script_actions).unwrap_or_default();
        ids.insert(key, scripts.len());
        scripts.push(ScriptDef { actions });
    }
    (scripts, ids)
}

pub(crate) fn read_script_actions(entries: &[(String, String)]) -> Vec<Action> {
    let mut out = Vec::new();
    for slot in 0..MAX_SCRIPT_SLOTS {
        let Some(raw) = entry(entries, &slot.to_string()) else {
            continue;
        };
        let mut parts = raw.splitn(2, ',');
        let kind = match parse_i64(parts.next().unwrap_or("")) {
            Some(n) if (0..i64::from(i32::MAX)).contains(&n) => n as u32,
            _ => continue,
        };
        let param = parse_i64(parts.next().unwrap_or("0")).unwrap_or(0);
        let param = param.clamp(i32::MIN as i64 + 1, i32::MAX as i64) as i32;
        out.push(Action { kind, param });
    }
    out
}

fn read_team_scripts(
    index: &SectionIndex<'_>,
    script_ids: &HashMap<String, usize>,
) -> (HashMap<String, TeamScriptRef>, Vec<String>) {
    let mut teams = HashMap::new();
    let mut team_order = Vec::new();
    let Some(list) = index.get("TeamTypes") else {
        return (teams, team_order);
    };
    for (_, id) in list {
        let id = id.trim();
        if id.is_empty() || is_none(id) {
            continue;
        }
        let key = normalize(id);
        if teams.contains_key(&key) {
            continue;
        }
        let entries = index.get(id);
        let script = entries.and_then(|entries| {
            let raw = entry(entries, "Script")?.trim();
            if raw.is_empty() || is_none(raw) {
                return None;
            }
            script_ids.get(&normalize(raw)).copied()
        });
        let full = entries
            .and_then(|entries| entry(entries, "Full"))
            .is_some_and(parse_bool_flag);
        let idx = team_order.len() as u32;
        team_order.push(key.clone());
        let capture_decision = entries
            .and_then(|fields| entry(fields, "MindControlDecision"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let field = |name: &str| entries.and_then(|rows| entry(rows, name));
        let mut group = field("Group")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(-1);
        if group == -1 {
            group = field("TaskForce")
                .and_then(|tf| index.get(tf))
                .and_then(|rows| entry(rows, "Group"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(-1);
        }
        let priority = field("Priority")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(7);
        let members_recruitable = field("AreTeamMembersRecruitable").is_none_or(parse_bool_flag);
        teams.insert(
            key,
            TeamScriptRef {
                idx,
                script,
                full,
                capture_decision,
                group,
                priority,
                members_recruitable,
            },
        );
    }
    (teams, team_order)
}

fn parse_bool_flag(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    matches!(t.as_bytes()[0].to_ascii_uppercase(), b'1' | b'T' | b'Y')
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

fn parse_i64(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{Unit, default_hp};

    /// Test-only stand-in for independent script start after ChangeScript Reset.
    /// Baseline uses a separate runScript / Advance path; that upper layer is not
    /// wired into this interpreter (`start_arrival` / `attach` are not resume signals).
    fn activate_held_script(teams: &mut Teams, group: u32) -> bool {
        let Some(g) = teams.groups.get_mut(&group) else {
            return false;
        };
        if g.done || g.phase != Phase::ScriptHold {
            return false;
        }
        g.index = 0;
        g.phase = Phase::Ready;
        true
    }

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> super::super::Sections {
        let mut map = super::super::Sections::new();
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

    #[test]
    fn controller_directive_follows_active_team_membership() {
        let mut teams = Teams::new(&sections(&[
            ("ScriptTypes", &[("0", "Hold")]),
            ("Hold", &[("0", "5,10")]),
            ("TeamTypes", &[("0", "Guard")]),
            ("Guard", &[("Script", "Hold"), ("MindControlDecision", "3")]),
        ]));
        let group = teams.start("Guard", SIDE_ENEMY);
        assert_ne!(group, 0);
        teams.attach(group, 1);
        assert_eq!(teams.capture_decision(1), 3);
        teams.detach(&[1]);
        assert_eq!(teams.capture_decision(1), 0);
    }

    fn campaign_battle(units: Vec<Unit>) -> Battle {
        let mut b = Battle::new(40, 40, units, vec![false; 40 * 40]);
        b.set_campaign(true);
        b
    }

    fn catalog_move_patrol_jump() -> super::super::Sections {
        sections(&[
            ("Waypoints", &[("0", "1002"), ("417", "5008")]), // (2,1) and (8,5)
            ("ScriptTypes", &[("0", "scMove")]),
            (
                "scMove",
                &[
                    ("0", "3,417"), // move large waypoint
                    ("1", "16,0"),  // patrol wp0
                    ("2", "6,1"),   // jump to line 1 → index 0
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scMove")]),
        ])
    }

    #[test]
    fn start_returns_zero_without_script_and_group_zero_attach_is_noop() {
        let secs = sections(&[
            ("TeamTypes", &[("0", "bare")]),
            ("bare", &[("House", "Soviets")]),
            ("ScriptTypes", &[("0", "empty")]),
            ("empty", &[]),
        ]);
        let mut teams = Teams::new(&secs);
        assert_eq!(teams.start("missing", SIDE_ENEMY), 0);
        assert_eq!(teams.start("bare", SIDE_ENEMY), 0);
        teams.attach(0, 9);
        assert!(teams.unit_group.is_empty());
    }

    #[test]
    fn script_transport_lands_unloads_detaches_and_flies_back() {
        use rera21_sim::battle::{CampaignEvent, JumpjetProfile};
        let mut teams = Teams::new(&sections(&[
            ("Waypoints", &[("0", "10015"), ("1", "10012")]),
            ("ScriptTypes", &[("0", "route")]),
            (
                "route",
                &[("0", "3,0"), ("1", "8,1"), ("2", "3,1"), ("3", "39,7")],
            ),
            ("TeamTypes", &[("0", "lift")]),
            ("lift", &[("Script", "route")]),
        ]));
        let mut b = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 11, 9),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 12, 9),
            unit(3, SIDE_PLAYER, KIND_TANK, 12, 10),
        ]);
        let group = teams.start("lift", SIDE_PLAYER);
        for id in [1, 2, 3] {
            teams.attach(group, id);
            assert!(b.configure_lift(id, if id == 3 { 2 } else { 0 }, 1, 1));
        }
        assert!(b.configure_motion(3, 100));
        assert!(b.configure_body_turn(3, 180));
        assert!(b.configure_jumpjet(
            3,
            JumpjetProfile {
                height: 500,
                climb: 10,
                crash: None,
                speed: 30,
                acceleration: 2,
                turn_rate: 4,
                guard_ticks: 27,
                ground_fire_up: 2,
                fire_frames: 6,
                hover_frames: 6,
                balloon_hover: false,
                deploy_to_land: false,
                deploy_frames: 0,
                deploy_frame_ticks: 0,
                walk_rate: 1,
                idle_rate: 0,
                hover_attack: true,
            }
        ));
        b.set_unload_ticks(7);
        assert!(b.script_load(SIDE_PLAYER, &[1, 2, 3], true));
        assert_eq!(b.cargo_count(3), 2);
        let mut locals = HashMap::new();
        let mut descending = false;
        let mut first_exit = None;
        let mut landed = None;
        let mut returning = false;
        for _ in 0..MOVE_TIMEOUT_TICKS {
            teams.tick(&mut b, &mut locals);
            if b.campaign_events().is_empty() {
                if b.air_height(3) != 0 && b.order_idle(3) {
                    descending = true;
                    assert!(matches!(teams.groups[&group].phase, Phase::Moving { .. }));
                }
                assert_eq!(b.cargo_count(3), 2);
            } else if b.cargo_count(3) != 0 {
                assert_eq!(b.air_height(3), 0);
                if landed.is_none() {
                    landed = Some(b.tick_count());
                    assert_eq!(teams.groups[&group].phase, Phase::Ready);
                    assert_eq!(b.cargo_count(3), 2);
                } else {
                    assert!(matches!(
                        teams.groups[&group].phase,
                        Phase::Unloading { .. }
                    ));
                }
                if b.cargo_count(3) == 1 {
                    first_exit.get_or_insert(b.tick_count());
                    assert!(!b.is_carried(2));
                    assert!(teams.unit_group.contains_key(&2));
                }
            } else if !returning {
                assert!(b.tick_count() - first_exit.expect("one passenger per visit") >= 7);
                assert!(!teams.unit_group.contains_key(&1));
                assert!(!teams.unit_group.contains_key(&2));
                assert!(!b.order_idle(3));
                returning = true;
            }
            if locals.get(&7) == Some(&true) {
                break;
            }
            b.tick();
        }
        assert!(descending && returning);
        assert_eq!(locals.get(&7), Some(&true));
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Touchdown {
                    id: 3,
                    x: 15,
                    y: 10
                },
                CampaignEvent::Touchdown {
                    id: 3,
                    x: 12,
                    y: 10
                },
            ]
        );
    }

    #[test]
    fn interrupted_waypoint_resumes_after_release_instead_of_advancing() {
        use rera21_sim::battle::WarheadEffects;
        for already_moving in [false, true] {
            let mut teams = Teams::new(&sections(&[
                ("Waypoints", &[("0", "1010")]),
                ("ScriptTypes", &[("0", "route")]),
                ("route", &[("0", "3,0"), ("1", "39,2")]),
                ("TeamTypes", &[("0", "team")]),
                ("team", &[("Script", "route")]),
            ]));
            let mut b = campaign_battle(vec![
                unit(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                unit(2, SIDE_ENEMY, KIND_TANK, 1, 2),
                unit(3, SIDE_PLAYER, KIND_TANK, 1, 3),
            ]);
            let group = teams.start("team", SIDE_PLAYER);
            teams.attach(group, 1);
            let mut locals = HashMap::new();
            if already_moving {
                teams.tick(&mut b, &mut locals);
                assert!(!b.order_idle(1));
            }
            b.warhead_hit(
                1,
                0,
                1,
                0,
                Some(WarheadEffects {
                    parasite: true,
                    paralyzes: 1,
                    ..Default::default()
                }),
            );
            assert!(b.script_move_suspended(1));
            for _ in 0..5 {
                teams.tick(&mut b, &mut locals);
                b.tick();
            }
            assert!(locals.is_empty());
            b.warhead_hit(
                2,
                0,
                0,
                0,
                Some(WarheadEffects {
                    sonic: true,
                    ..Default::default()
                }),
            );
            assert!(!b.script_move_suspended(1));
            teams.tick(&mut b, &mut locals);
            assert!(!b.order_idle(1));
            assert!(locals.is_empty());
        }
    }

    #[test]
    fn an_outgoing_team_exits_before_the_next_script_line() {
        for (start, goal, should_finish) in [(1, 7, false), (1, 5, true), (7, 3, true)] {
            let dest = (1000 + goal).to_string();
            let mut teams = Teams::new(&sections(&[
                ("Waypoints", &[("0", &dest)]),
                ("ScriptTypes", &[("0", "route")]),
                ("route", &[("0", "3,0"), ("1", "39,2")]),
                ("TeamTypes", &[("0", "team")]),
                ("team", &[("Script", "route")]),
            ]));
            let mut battle = campaign_battle(vec![unit(1, SIDE_ALLY, KIND_TANK, start, 1)]);
            assert!(battle.set_playable((0..1600).map(|i| i % 40 <= 5).collect()));
            let group = teams.start("team", SIDE_ALLY);
            teams.attach(group, 1);
            let mut locals = HashMap::new();
            for _ in 0..128 {
                teams.tick(&mut battle, &mut locals);
                battle.tick();
            }
            assert_eq!(battle.units().is_empty(), !should_finish);
            assert_eq!(locals.contains_key(&2), should_finish);
        }
    }

    #[test]
    fn move_large_waypoint_issues_once_then_advances_when_idle() {
        let secs = catalog_move_patrol_jump();
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        assert_ne!(group, 0);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        // Ready → Moving(issued=false) → issues move once this tick.
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));
        // Without battle.tick, a second script tick must not leave the unit idle
        // at the start cell (would mean a cancelled / re-targeted order).
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));
        // Completing a waypoint and issuing its successor are separate visits.
        for _ in 0..MOVE_TIMEOUT_TICKS {
            battle.tick();
            let u = battle.units().iter().find(|u| u.id == 1).unwrap();
            if (u.x, u.y) == (8, 5) {
                assert!(
                    battle.order_idle(1),
                    "first waypoint must be idle before the next script order"
                );
                teams.tick(&mut battle, &mut locals);
                assert!(battle.order_idle(1));
                battle.tick();
                teams.tick(&mut battle, &mut locals);
                assert!(
                    !battle.order_idle(1),
                    "after first waypoint, script must move toward the second"
                );
                let u = battle.units().iter().find(|u| u.id == 1).unwrap();
                assert_eq!((u.x, u.y), (8, 5));
                return;
            }
            teams.tick(&mut battle, &mut locals);
        }
        panic!("must visit first waypoint (8,5)");
    }

    #[test]
    fn jump_is_one_based_and_deferred_one_tick() {
        let secs = sections(&[
            ("Waypoints", &[("0", "1001")]),
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "39,7"), // set local 7
                    ("1", "6,1"),  // jump to line 1 → index 0 (deferred)
                    ("2", "40,7"), // clear — should not run in a tight same-tick loop forever
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&7), Some(&true));
        // Jump pending: local must still be true; clear line not reached this tick.
        assert_eq!(locals.get(&7), Some(&true));
        // Next tick resumes at index 0 → set local again (still true), then jump pending.
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&7), Some(&true));
        // Bounded steps: never drained into clear via same-frame jump.
        assert_ne!(locals.get(&7), Some(&false));
    }

    #[test]
    fn guard_waits_seconds_times_fifteen() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,2"), ("1", "39,1")]), // guard 2s, then set local
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        // Dispatch at tick 0 → end_tick = 0 + 2×15; advance when tick_count >= end.
        teams.tick(&mut battle, &mut locals);
        assert!(!locals.contains_key(&1));
        for _ in 0..(2 * TICKS_PER_SECOND - 1) {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            assert!(!locals.contains_key(&1));
        }
        battle.tick(); // tick_count reaches end_tick
        teams.tick(&mut battle, &mut locals);
        assert!(!locals.contains_key(&1));
        assert_eq!(teams.groups[&group].phase, Phase::JumpPending { index: 1 });
        assert_eq!(teams.groups[&group].index, 0);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&1), Some(&true));
    }

    #[test]
    fn team_airlift_guard_clock_and_ground_readiness_are_independent() {
        let data = sections(&[
            ("Waypoints", &[("3", "4004")]),
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,1"), ("1", "3,3")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc"), ("Full", "yes")]),
        ]);
        for landing in [1, TICKS_PER_SECOND, TICKS_PER_SECOND + 7] {
            let mut teams = Teams::new(&data);
            let group = teams.start_airlift("tm", SIDE_ENEMY);
            assert!(teams.group_alive(group));
            assert!(!teams.groups[&group].preload);
            let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
            let mut locals = HashMap::new();
            let issued = landing.max(TICKS_PER_SECOND + 1);
            for tick in 0..=issued {
                if tick == landing {
                    teams.land_airlift_member(group, 1, &mut battle);
                    assert!(teams.finish_airlift(group));
                    assert!(!teams.finish_airlift(group));
                }
                teams.tick(&mut battle, &mut locals);
                assert!(teams.group_alive(group));
                if tick < TICKS_PER_SECOND {
                    assert_eq!(
                        teams.groups[&group].phase,
                        Phase::Guarding {
                            end_tick: TICKS_PER_SECOND
                        }
                    );
                }
                if tick > TICKS_PER_SECOND && tick < landing {
                    assert_eq!(teams.groups[&group].phase, Phase::AwaitingLanding);
                }
                if tick < issued {
                    assert!(battle.order_idle(1));
                    battle.tick();
                }
            }
            assert!(matches!(
                teams.groups[&group].phase,
                Phase::Moving {
                    x: 4,
                    y: 4,
                    issued: true,
                    ..
                }
            ));
            assert!(!battle.order_idle(1));
        }
    }

    #[test]
    fn team_airlift_staggered_landings_join_the_active_waypoint_individually() {
        let mut teams = Teams::new(&sections(&[
            ("Waypoints", &[("3", "4004")]),
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "3,3"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]));
        let group = teams.start_airlift("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ]);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(teams.groups[&group].phase, Phase::AwaitingLanding);
        assert!(battle.order_idle(1) && battle.order_idle(2));

        battle.tick();
        teams.land_airlift_member(group, 1, &mut battle);
        teams.tick(&mut battle, &mut locals);
        assert!(teams.busy(1) && !teams.busy(2));
        assert!(!battle.order_idle(1) && battle.order_idle(2));

        // The first member comes to rest before its teammate reaches the ground.
        battle.script_stop(SIDE_ENEMY, &[1]);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(battle.order_idle(1) && battle.order_idle(2));
        assert!(!locals.contains_key(&1));
        let active = teams.groups[&group].phase;
        teams.land_airlift_member(group, 2, &mut battle);
        assert!(teams.finish_airlift(group));
        assert!(battle.order_idle(1) && !battle.order_idle(2));
        assert_eq!(teams.groups[&group].phase, active);
        battle.script_stop(SIDE_ENEMY, &[2]);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(!locals.contains_key(&1));
        assert_eq!(teams.groups[&group].phase, Phase::Ready);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&1), Some(&true));
        assert!(!teams.busy(1) && !teams.busy(2));
    }

    #[test]
    fn team_airlift_without_survivors_or_released_script_cannot_resume() {
        let data = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,1"), ("1", "39,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&data);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        let mut locals = HashMap::new();
        let lost = teams.start_airlift("tm", SIDE_ENEMY);
        teams.tick(&mut battle, &mut locals);
        assert!(teams.finish_airlift(lost));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(!teams.group_alive(lost));
        let cancelled = teams.start_airlift("tm", SIDE_ENEMY);
        teams.release_team("tm", &mut battle);
        assert!(!teams.finish_airlift(cancelled));
        assert!(!teams.group_alive(cancelled));
        assert!(!locals.contains_key(&8));
    }

    #[test]
    fn guard_zero_completes_on_entry_and_next_line_runs_on_next_visit() {
        let mut teams = Teams::new(&sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,0"), ("1", "39,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]));
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(teams.groups[&group].phase, Phase::JumpPending { index: 1 });
        assert!(!locals.contains_key(&8));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&8), Some(&true));
    }

    #[test]
    fn quarry_checks_directed_house_ties_even_for_shared_display_sides() {
        let mut b = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ]);
        b.configure_mission_houses(Some(3), [(1, 3), (2, 1)]);
        for id in 1..=3 {
            b.assign_mission_house(id, id);
        }
        assert_eq!(pick_quarry_target(&b, SIDE_ENEMY, &[1], 4), Some(2));
        b.set_house_alliance(1, 2, true);
        assert_eq!(pick_quarry_target(&b, SIDE_ENEMY, &[1], 4), None);
        b.set_house_alliance(1, 3, false);
        assert_eq!(pick_quarry_target(&b, SIDE_ENEMY, &[1], 4), Some(3));
    }

    #[test]
    fn attack_quarry_prefers_matching_kind_and_waypoint_picks_cell() {
        let secs = sections(&[
            ("Waypoints", &[("3", "4004")]), // (4,4)
            ("ScriptTypes", &[("0", "scA"), ("1", "scB")]),
            ("scA", &[("0", "0,4")]), // attack infantry quarry only
            ("scB", &[("0", "1,3")]), // attack waypoint 3
            ("TeamTypes", &[("0", "tmA"), ("1", "tmB")]),
            ("tmA", &[("Script", "scA")]),
            ("tmB", &[("Script", "scB")]),
        ]);
        let mut teams = Teams::new(&secs);
        let g_inf = teams.start("tmA", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            unit(3, SIDE_PLAYER, KIND_TANK, 1, 0),
        ]);
        teams.attach(g_inf, 1);
        let mut locals = HashMap::new();
        assert_eq!(pick_quarry_target(&battle, SIDE_ENEMY, &[1], 4), Some(2));
        teams.tick(&mut battle, &mut locals);
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));

        let g_wp = teams.start("tmB", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(10, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(11, SIDE_PLAYER, KIND_BASE, 4, 4),
            unit(12, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
        ]);
        teams.attach(g_wp, 10);
        assert_eq!(
            battle.script_waypoint_target(SIDE_ENEMY, &[10], 4, 4),
            Some(11)
        );
        teams.tick(&mut battle, &mut locals);
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(10));
    }

    #[test]
    fn patrol_chooses_the_ranked_leader_and_uses_global_scan_ticks() {
        use rera21_sim::battle::UnitSpec;
        let secs = sections(&[
            ("AI", &[("PatrolScan", ".01"), ("PatrolScan", ".02")]),
            ("VehicleTypes", &[("0", "Scout"), ("1", "Leader")]),
            ("Scout", &[("Strength", "80")]),
            ("Leader", &[("Strength", "100"), ("LeadershipRating", "9")]),
            ("Waypoints", &[("0", "8020")]),
            ("ScriptTypes", &[("0", "route")]),
            ("route", &[("0", "16,0"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "squad")]),
            ("squad", &[("Script", "route")]),
        ]);
        let rules = crate::rules::Rules::new(&secs);
        let mut teams = Teams::new(&secs);
        assert_eq!(teams.patrol_scan, 14);
        teams.bind_patrol(&secs, &rules);
        assert_eq!(teams.patrol_scan, 18);
        let group = teams.start("squad", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 2, 8),
            unit(2, SIDE_ENEMY, KIND_TANK, 14, 8),
            unit(3, SIDE_ALLY, KIND_BASE, 14, 10),
        ]);
        battle.configure_mission_houses(Some(0), []);
        battle.assign_mission_house(3, 2);
        let gun = UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 4 * 256,
            damage: 25,
            rof: 10,
            speed: 5,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        for (id, name) in [(1, "Scout"), (2, "Leader")] {
            teams.attach(group, id);
            let index = rules.get(name).unwrap().index;
            assert!(battle.configure_catalog_unit(id, Some(index), gun));
            battle.assign_mission_house(id, 1);
        }
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(matches!(
            teams.groups[&group].phase,
            Phase::Patrolling {
                contact: Some(3),
                ..
            }
        ));
        battle.set_house_alliance(1, 2, true);
        for _ in 1..teams.patrol_scan {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
        }
        assert!(!locals.contains_key(&3));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(matches!(
            teams.groups[&group].phase,
            Phase::Patrolling { contact: None, .. }
        ));
    }

    #[test]
    fn patrol_interrupts_for_combat_then_rejoins_the_waypoint_before_advancing() {
        let mut teams = Teams::new(&sections(&[
            ("Waypoints", &[("0", "8020")]),
            ("ScriptTypes", &[("0", "route")]),
            ("route", &[("0", "16,0"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "squad")]),
            ("squad", &[("Script", "route")]),
        ]));
        let group = teams.start("squad", SIDE_ENEMY);
        teams.attach(group, 1);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 2, 8),
            Unit {
                hp: 1,
                ..unit(2, SIDE_ALLY, KIND_BASE, 12, 9)
            },
        ]);
        battle.configure_mission_houses(Some(0), []);
        battle.assign_mission_house(1, 1);
        battle.assign_mission_house(2, 2);
        let mut locals = HashMap::new();
        let mut interrupted = false;
        let mut fired = false;
        for _ in 0..MOVE_TIMEOUT_TICKS {
            teams.tick(&mut battle, &mut locals);
            if locals.get(&3) == Some(&true) {
                assert!(interrupted && fired);
                assert_eq!((battle.units()[0].x, battle.units()[0].y), (20, 8));
                return;
            }
            interrupted |= matches!(
                teams.groups[&group].phase,
                Phase::Patrolling {
                    contact: Some(2),
                    ..
                }
            );
            battle.tick();
            fired |= battle.shots().iter().any(|s| s.from == 1 && s.to == 2);
        }
        panic!("patrol did not return to its waypoint");
    }

    #[test]
    fn waypoint_salvo_hits_a_hostile_house_through_a_non_anchor_foundation_cell() {
        use rera21_sim::battle::{Ballistics, RocketRules, UnitSpec};

        let mut teams = Teams::new(&sections(&[
            ("Waypoints", &[("0", "2012")]),
            ("ScriptTypes", &[("0", "fire")]),
            ("fire", &[("0", "1,0"), ("1", "39,2")]),
            ("TeamTypes", &[("0", "squad")]),
            ("squad", &[("Script", "fire")]),
        ]));
        let group = teams.start("squad", SIDE_ENEMY);
        teams.attach(group, 1);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 1, 1),
            unit(2, SIDE_ALLY, KIND_BASE, 10, 1),
        ]);
        battle.configure_mission_houses(Some(0), [(1, 2)]);
        battle.assign_mission_house(1, 1);
        battle.assign_mission_house(2, 2);
        assert!(battle.reserve_structure(2, 3, 2));
        assert_eq!(battle.script_waypoint_target(SIDE_ENEMY, &[1], 12, 2), None);
        battle.set_house_alliance(1, 2, false);
        assert_eq!(battle.script_waypoint_target(SIDE_ENEMY, &[1], 13, 2), None);
        assert_eq!(
            battle.script_waypoint_target(SIDE_ENEMY, &[1], 12, 2),
            Some(2)
        );

        let structure = UnitSpec {
            max_hp: default_hp(KIND_BASE),
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(battle.configure(2, structure));
        assert!(battle.configure(
            1,
            UnitSpec {
                max_hp: default_hp(KIND_TANK),
                targets: 1,
                range_256: 14 * 256,
                damage: 20,
                rof: 10,
                speed: 4,
                ..structure
            }
        ));
        assert!(battle.configure_guard(1, 0, true));
        let shot = Ballistics {
            style: 1,
            speed_256: 38,
            acceleration_q8: 102,
            launch_ticks: 60,
            spread_256: 256,
            edge_1000: 250,
            rocket: Some(RocketRules {
                count: 1,
                tilt: 60,
                initial: 430,
                final_pitch: 1024,
                turn: 65,
                altitude: 768,
                body: 256,
                lazy: true,
                regen: 40,
                release: 60,
                strength: 50,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(battle.configure_ballistics(1, shot, Ballistics::default()));
        let mut next = 3;
        battle.sync_flight_ids(&mut next);
        let mut locals = HashMap::new();
        let mut airborne = false;
        let mut hit = false;
        for _ in 0..400 {
            teams.tick(&mut battle, &mut locals);
            battle.tick();
            airborne |= battle.missile_samples().next().is_some();
            hit |= battle
                .combat_wounds()
                .iter()
                .any(|w| w.0 == 2 && w.3 == 1 && w.5 > 0);
            if hit {
                break;
            }
        }
        assert!(airborne && hit);
        assert!(battle.units()[1].hp < structure.max_hp);
        assert!(!locals.contains_key(&2));
    }

    #[test]
    fn unknown_action_skips_and_dead_members_are_pruned() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "99,0"), ("1", "39,4")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&4), Some(&true));
        teams.detach(&[1]);
        assert!(!teams.unit_group.contains_key(&1));
        // Simulate death: rebuild battle without unit 2.
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.tick(&mut battle, &mut locals);
        assert!(!teams.unit_group.contains_key(&2));
        // Empty group cleaned.
        assert!(!teams.groups.contains_key(&group));
    }

    #[test]
    fn set_and_clear_local_are_team_wide_and_ordered() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "39,2"), ("1", "40,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&2), Some(&true));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&2), Some(&false));
    }

    #[test]
    fn script_slots_cap_at_fifty_in_order() {
        let mut slots: Vec<(String, String)> = Vec::new();
        for i in 0..60 {
            slots.push((i.to_string(), format!("39,{i}")));
        }
        let slot_refs: Vec<(&str, &str)> = slots
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &slot_refs),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let teams = Teams::new(&secs);
        let actions = &teams.scripts[0].actions;
        assert_eq!(actions.len(), 50);
        assert_eq!(actions[0].param, 0);
        assert_eq!(actions[49].param, 49);
    }

    #[test]
    fn scripted_groups_and_outcomes_follow_actual_instance_count() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        for id in 1..=1025 {
            assert_eq!(teams.start("tm", SIDE_PLAYER), id);
            teams.push_team_outcome("TM".into(), true);
        }
        assert_eq!(teams.take_team_outcomes().len(), 1025);
        teams.next_group = u32::MAX;
        assert_eq!(teams.start("tm", SIDE_PLAYER), u32::MAX);
        assert_eq!(teams.start("tm", SIDE_PLAYER), 0);
        assert_eq!(teams.groups.len(), 1026);
    }

    #[test]
    fn group_alive_survives_sibling_detach_same_team_type() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let g1 = teams.start("tm", SIDE_ENEMY);
        let g2 = teams.start("tm", SIDE_ENEMY);
        assert_ne!(g1, 0);
        assert_ne!(g2, 0);
        assert_ne!(g1, g2);
        teams.attach(g1, 1);
        teams.attach(g2, 2);
        assert!(teams.group_alive(g1));
        assert!(teams.group_alive(g2));
        assert!(!teams.group_alive(0));
        assert!(!teams.group_alive(99));

        teams.detach(&[1]);
        assert!(!teams.group_alive(g1));
        assert!(teams.group_alive(g2));
    }

    #[test]
    fn arrival_waypoint_success_and_local_use_separate_visits() {
        let mut teams = Teams::new(&sections(&[
            ("Waypoints", &[("0", "3004")]),
            ("ScriptTypes", &[("0", "route")]),
            ("route", &[("0", "3,0"), ("1", "49,0"), ("2", "39,2")]),
            ("TeamTypes", &[("0", "team")]),
            ("team", &[("Script", "route")]),
        ]));
        let mut b = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_TANK, 4, 3)]);
        let group = teams.start_arrival("team", SIDE_PLAYER);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        for visit in 0..4 {
            teams.tick(&mut b, &mut locals);
            assert_eq!(locals.contains_key(&2), visit == 3);
            if visit < 3 {
                assert_eq!(teams.groups[&group].succeeded, visit == 2);
            }
            assert!(b.order_idle(1));
            b.tick();
        }
    }

    #[test]
    fn start_arrival_marks_full_preload_recruit_start_does_not() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,1")]),
            ("TeamTypes", &[("0", "tmFull"), ("1", "tmEmpty")]),
            ("tmFull", &[("Script", "sc"), ("Full", "yes")]),
            ("tmEmpty", &[("Script", "sc"), ("Full", "no")]),
        ]);
        let mut teams = Teams::new(&secs);
        let g_full = teams.start_arrival("tmFull", SIDE_ENEMY);
        let g_empty = teams.start_arrival("tmEmpty", SIDE_ENEMY);
        let g_recruit = teams.start("tmFull", SIDE_ENEMY);
        assert_ne!(g_full, 0);
        assert!(teams.groups.get(&g_full).unwrap().preload);
        assert!(!teams.groups.get(&g_empty).unwrap().preload);
        assert!(!teams.groups.get(&g_recruit).unwrap().preload);
    }

    #[test]
    fn prune_keeps_carried_and_idle_ignores_cabin() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "5,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_TANK, 1, 2),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        assert!(battle.board(&[(1, 1)], 2, 5, 1));
        assert!(battle.is_carried(1));
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(
            teams.unit_group.contains_key(&1),
            "cabin passenger must survive prune"
        );
        assert!(team_all_idle(&battle, &[1, 2, 3]));
        battle.script_move(SIDE_PLAYER, &[2], 5, 5);
        assert!(!team_all_idle(&battle, &[1, 2, 3]));
        assert!(
            team_all_idle(&battle, &[1]),
            "only-cabin roster is not treated as busy"
        );
    }

    #[test]
    fn busy_active_count_and_release_keep_shared_script_team_types_apart() {
        let secs = sections(&[
            ("Waypoints", &[("0", "5005")]),
            ("ScriptTypes", &[("0", "scShared")]),
            ("scShared", &[("0", "3,0")]),
            ("TeamTypes", &[("0", "tmA"), ("1", "tmB")]),
            ("tmA", &[("Script", "scShared")]),
            ("tmB", &[("Script", "scShared")]),
        ]);
        let mut teams = Teams::new(&secs);
        let ga = teams.start("tmA", SIDE_ENEMY);
        let gb = teams.start("tmB", SIDE_ENEMY);
        assert_ne!(ga, 0);
        assert_ne!(gb, 0);
        assert_eq!(teams.active_count("tmA"), 1);
        assert_eq!(teams.active_count("TMB"), 1);
        assert_eq!(teams.active_count("missing"), 0);

        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            unit(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
        ]);
        teams.attach(ga, 1);
        teams.attach(ga, 3);
        teams.attach(gb, 2);
        assert!(teams.busy(1));
        assert!(teams.busy(2));
        assert!(teams.busy(3));
        assert!(!teams.busy(99));

        // Player takeover: detach before release — must not be stopped by release.
        teams.detach(&[3]);
        assert!(!teams.busy(3));

        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));
        assert!(!battle.order_idle(2));

        teams.release_team("tmA", &mut battle);
        assert!(!teams.busy(1));
        assert!(teams.busy(2));
        assert_eq!(teams.active_count("tmA"), 0);
        assert_eq!(teams.active_count("tmB"), 1);
        assert!(!teams.groups.contains_key(&ga));
        assert!(teams.groups.contains_key(&gb));
        assert!(battle.order_idle(1));
        assert!(!battle.order_idle(2));
        // Living units stay on the map (including the released member).
        assert!(battle.units().iter().any(|u| u.id == 1 && u.hp > 0));
        assert!(battle.units().iter().any(|u| u.id == 2 && u.hp > 0));
        assert!(battle.units().iter().any(|u| u.id == 3 && u.hp > 0));
    }

    #[test]
    fn members_for_flash_dedups_current_groups_and_skips_done_or_unknown() {
        let secs = sections(&[
            ("Waypoints", &[("0", "5005")]),
            ("ScriptTypes", &[("0", "scShared")]),
            ("scShared", &[("0", "3,0")]),
            ("TeamTypes", &[("0", "tmA"), ("1", "tmB")]),
            ("tmA", &[("Script", "scShared")]),
            ("tmB", &[("Script", "scShared")]),
        ]);
        let mut teams = Teams::new(&secs);
        assert!(teams.members_for_flash("missing").is_empty());
        assert!(teams.members_for_flash("none").is_empty());
        assert!(teams.members_for_flash("").is_empty());

        let ga1 = teams.start("tmA", SIDE_ENEMY);
        let ga2 = teams.start("tmA", SIDE_ENEMY);
        let gb = teams.start("tmB", SIDE_ENEMY);
        assert_ne!(ga1, 0);
        assert_ne!(ga2, 0);
        assert_ne!(gb, 0);

        // Attach out of order across two tmA groups; flash list must sort uniquely.
        teams.attach(ga1, 30);
        teams.attach(ga1, 10);
        teams.attach(ga2, 20);
        teams.attach(ga2, 10); // moves 10 onto ga2; both groups still contribute
        teams.attach(gb, 99);
        // Stale list noise: duplicate self-id collapses; foreign-group id is ignored.
        if let Some(g) = teams.groups.get_mut(&ga1) {
            g.members.push(30);
            g.members.push(20); // bound to ga2, not counted via ga1
        }
        assert_eq!(teams.members_for_flash("tmA"), vec![10, 20, 30]);
        assert_eq!(teams.members_for_flash("TMA"), vec![10, 20, 30]);
        assert_eq!(teams.members_for_flash("tmB"), vec![99]);

        // Detach removes from current membership.
        teams.detach(&[20]);
        assert_eq!(teams.members_for_flash("tmA"), vec![10, 30]);

        // Mark one group done: only the other current group remains.
        if let Some(g) = teams.groups.get_mut(&ga1) {
            g.done = true;
        }
        assert_eq!(teams.members_for_flash("tmA"), vec![10]);
        assert_eq!(teams.members_for_flash("tmB"), vec![99]);
    }

    fn catalog_change_script_team() -> super::super::Sections {
        // Sparse ScriptTypes / TeamTypes keys: index is list order, not the key number.
        sections(&[
            (
                "ScriptTypes",
                &[("0", "scOld"), ("7", "scNew"), ("20", "scOther")],
            ),
            (
                "scOld",
                &[
                    ("0", "39,1"), // set local 1
                    ("1", "17,1"), // ChangeScript → scNew (list index 1)
                    ("2", "39,9"), // must not run after 17 without resume
                ],
            ),
            ("scNew", &[("0", "39,2"), ("1", "40,2")]),
            ("scOther", &[("0", "39,3")]),
            (
                "TeamTypes",
                &[("0", "tmOld"), ("4", "tmNew"), ("9", "tmSpare")],
            ),
            ("tmOld", &[("Script", "scOld")]),
            ("tmNew", &[("Script", "scNew")]),
            ("tmSpare", &[("Script", "scOther")]),
        ])
    }

    #[test]
    fn change_script_uses_script_types_list_index_and_holds() {
        let secs = catalog_change_script_team();
        let mut teams = Teams::new(&secs);
        assert_eq!(teams.scripts.len(), 3);
        let group = teams.start("tmOld", SIDE_ENEMY);
        assert_ne!(group, 0);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();

        // The local change and ChangeScript consume separate visits.
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&1), Some(&true));
        assert!(!locals.contains_key(&2));
        assert!(!locals.contains_key(&9));
        assert_eq!(teams.groups[&group].phase, Phase::Ready);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::ScriptHold);
        assert_eq!(teams.groups.get(&group).unwrap().script, 1);

        // Further ticks must not auto-consume replacement line 0.
        teams.tick(&mut battle, &mut locals);
        teams.tick(&mut battle, &mut locals);
        assert!(!locals.contains_key(&2));
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::ScriptHold);

        // Independent activation (upper Advance / runScript not wired) starts line 0.
        assert!(activate_held_script(&mut teams, group));
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&2), Some(&true));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&2), Some(&false));
    }

    #[test]
    fn change_script_illegal_index_holds_without_retrigger() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "17,99"), // illegal ScriptTypes index
                    ("1", "39,5"),
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::LineHold);
        assert_eq!(teams.groups.get(&group).unwrap().index, 0);
        assert_eq!(teams.groups.get(&group).unwrap().script, 0);
        for _ in 0..4 {
            teams.tick(&mut battle, &mut locals);
        }
        assert!(!locals.contains_key(&5));
        // LineHold is not ScriptHold; independent activation must refuse.
        assert!(!activate_held_script(&mut teams, group));
    }

    #[test]
    fn change_script_batch_step_does_not_enter_replacement() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "scA"), ("1", "scB")]),
            (
                "scA",
                &[("0", "39,1"), ("1", "39,2"), ("2", "17,1"), ("3", "39,8")],
            ),
            ("scB", &[("0", "39,7")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scA")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&1), Some(&true));
        assert!(!locals.contains_key(&2));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&2), Some(&true));
        assert_eq!(teams.groups[&group].phase, Phase::Ready);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(
            !locals.contains_key(&7),
            "replacement must not run same tick"
        );
        assert!(!locals.contains_key(&8));
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::ScriptHold);
    }

    #[test]
    fn change_team_sparse_index_transfers_members_and_defers_start() {
        let order_probe = Teams::new(&catalog_change_script_team());
        assert_eq!(order_probe.team_order, vec!["TMOLD", "TMNEW", "TMSPARE"]);
        let secs_ct = sections(&[
            ("ScriptTypes", &[("0", "scSwitch"), ("1", "scNew")]),
            ("scSwitch", &[("0", "18,1")]), // ChangeTeam → tmNew (list index 1)
            // set local 4 then multi-tick guard(5) so the new team stays active.
            ("scNew", &[("0", "39,4"), ("1", "5,5")]),
            ("TeamTypes", &[("0", "tmOld"), ("4", "tmNew")]),
            ("tmOld", &[("Script", "scSwitch")]),
            ("tmNew", &[("Script", "scNew")]),
        ]);
        let mut teams = Teams::new(&secs_ct);
        let old = teams.start("tmOld", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 3, 3), // wrong side — excluded
        ]);
        teams.attach(old, 1);
        teams.attach(old, 2);
        teams.attach(old, 3);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);

        // Old instance released; new identity owns the same living same-side roster.
        assert!(!teams.groups.contains_key(&old));
        assert!(
            !locals.contains_key(&4),
            "ResumePending must not run line 0 same tick"
        );
        let new_id = *teams.unit_group.get(&1).expect("member 1 rebound");
        assert_eq!(teams.unit_group.get(&2), Some(&new_id));
        assert_ne!(teams.unit_group.get(&3), Some(&new_id));
        let g = teams.groups.get(&new_id).unwrap();
        assert_eq!(g.team, "TMNEW");
        assert_eq!(g.phase, Phase::ResumePending);
        assert_eq!(g.members, vec![1, 2]);

        // Resume sets the local. Guard begins on the following visit.
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&4), Some(&true));
        assert!(teams.busy(1));
        assert!(teams.busy(2));
        assert_eq!(teams.members_for_flash("tmNew"), vec![1, 2]);
        assert_eq!(teams.groups[&new_id].phase, Phase::Ready);
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(matches!(
            teams.groups.get(&new_id).unwrap().phase,
            Phase::Guarding { .. }
        ));
        // Guard remains active across further ticks (5s × 15).
        for _ in 0..3 {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            assert!(teams.busy(1));
            assert!(teams.busy(2));
            assert_eq!(teams.members_for_flash("tmNew"), vec![1, 2]);
        }
    }

    #[test]
    fn change_team_single_line_script_ends_and_releases() {
        // Only set local as the last (sole) line: tick_with_targets cleans done and releases.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "scSwitch"), ("1", "scDone")]),
            ("scSwitch", &[("0", "18,1")]),
            ("scDone", &[("0", "39,4")]),
            ("TeamTypes", &[("0", "tmOld"), ("1", "tmDone")]),
            ("tmOld", &[("Script", "scSwitch")]),
            ("tmDone", &[("Script", "scDone")]),
        ]);
        let mut teams = Teams::new(&secs);
        let old = teams.start("tmOld", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
        ]);
        teams.attach(old, 1);
        teams.attach(old, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(!teams.groups.contains_key(&old));
        assert!(!locals.contains_key(&4), "one-tick defer before line 0");
        let new_id = *teams.unit_group.get(&1).expect("member rebound");
        assert_eq!(
            teams.groups.get(&new_id).unwrap().phase,
            Phase::ResumePending
        );

        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&4), Some(&true));
        assert!(!teams.busy(1), "single-line end releases members");
        assert!(!teams.busy(2));
        assert!(teams.members_for_flash("tmDone").is_empty());
        assert!(!teams.groups.contains_key(&new_id));
    }

    #[test]
    fn change_team_illegal_index_retains_team_without_retrigger() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "18,-1"), ("1", "39,6")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(teams.groups.contains_key(&group));
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::LineHold);
        assert_eq!(teams.groups.get(&group).unwrap().team, "TM");
        for _ in 0..3 {
            teams.tick(&mut battle, &mut locals);
        }
        assert!(!locals.contains_key(&6));
        assert_eq!(teams.unit_group.get(&1), Some(&group));
    }

    #[test]
    fn change_script_clears_pending_orders_while_held() {
        let secs = sections(&[
            ("Waypoints", &[("0", "5005")]),
            ("ScriptTypes", &[("0", "scA"), ("1", "scB")]),
            (
                "scA",
                &[
                    ("0", "3,0"),  // move
                    ("1", "17,1"), // change after move completes
                ],
            ),
            ("scB", &[("0", "39,11")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scA")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        // Issue move.
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));
        // Drive to waypoint then ChangeScript.
        for _ in 0..MOVE_TIMEOUT_TICKS {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            if teams.groups.get(&group).map(|g| g.phase) == Some(Phase::ScriptHold) {
                break;
            }
        }
        assert_eq!(teams.groups.get(&group).unwrap().phase, Phase::ScriptHold);
        assert!(
            battle.order_idle(1),
            "ChangeScript must clear pending move before hold"
        );
        teams.tick(&mut battle, &mut locals);
        assert!(
            !locals.contains_key(&11),
            "held replacement must not auto-fire"
        );
        // Upper-layer Advance / runScript not wired; test-only independent activation.
        assert!(activate_held_script(&mut teams, group));
        teams.tick(&mut battle, &mut locals);
        assert_eq!(locals.get(&11), Some(&true));
    }

    fn run_fx(
        teams: &mut Teams,
        battle: &mut Battle,
        locals: &mut HashMap<u32, bool>,
        fx: &mut ScriptFx<'_>,
    ) {
        let empty = HashMap::new();
        fx.tick = battle.tick_count();
        teams.tick_with_targets(battle, locals, &empty, fx);
    }

    #[test]
    fn change_house_transfers_same_side_different_house_and_continues() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            // ChangeHouse → Cuba, set local, then Guard keeps binding past same-tick release.
            ("sc", &[("0", "20,2"), ("1", "39,7"), ("2", "5,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(1, "SOVIETS".into());
        house_by_id.insert(2, "CUBA".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("SOVIETS".into(), 0);
        house_pop_index.insert("CUBA".into(), 1);
        let player_keys = HashSet::new();
        let ally_keys = HashSet::new();

        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        owner_by_unit.insert(2, 0);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };

        assert_eq!(battle.units()[0].side, SIDE_ENEMY);
        assert_eq!(owner_by_unit.get(&1), Some(&1));
        assert_eq!(owner_by_unit.get(&2), Some(&1));
        assert_eq!(locals.get(&7), Some(&true), "must continue to next line");
        assert!(teams.busy(1));
        assert_eq!(teams.groups.get(&group).unwrap().side, SIDE_ENEMY);

        // The visit after the local change starts Guard, then a full second elapses.
        assert_eq!(teams.groups[&group].phase, Phase::Ready);
        for _ in 0..=TICKS_PER_SECOND {
            battle.tick();
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
            assert!(teams.busy(1));
        }
        assert!(matches!(
            teams.groups[&group].phase,
            Phase::JumpPending { .. }
        ));
        battle.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert!(!teams.busy(1), "guard end must release binding");
        assert!(!teams.groups.contains_key(&group));
    }

    #[test]
    fn change_house_same_owner_or_invalid_still_advances_without_detach() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "20,1"),  // already Soviets
                    ("1", "20,99"), // invalid house id
                    ("2", "39,3"),
                    ("3", "5,1"), // Guard keeps binding past same-tick release
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(1, "SOVIETS".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("SOVIETS".into(), 0);
        let player_keys = HashSet::new();
        let ally_keys = HashSet::new();

        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams.attach(group, 1);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert_eq!(owner_by_unit.get(&1), Some(&0));
        assert_eq!(locals.get(&3), Some(&true));
        assert!(teams.busy(1), "script must stay bound");

        // The visit after the local change starts Guard, then a full second elapses.
        assert_eq!(teams.groups[&group].phase, Phase::Ready);
        for _ in 0..=TICKS_PER_SECOND {
            battle.tick();
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
            assert!(teams.busy(1), "script must stay bound");
        }
        assert!(matches!(
            teams.groups[&group].phase,
            Phase::JumpPending { .. }
        ));
        battle.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert!(!teams.busy(1), "guard end must release binding");
        assert!(!teams.groups.contains_key(&group));
        assert_eq!(owner_by_unit.get(&1), Some(&0));
    }

    #[test]
    fn change_house_owner_changed_only_for_known_different_house() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            // ChangeHouse → Cuba, then set local so the line advances.
            ("sc", &[("0", "20,2"), ("1", "39,4")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(1, "SOVIETS".into());
        house_by_id.insert(2, "CUBA".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("SOVIETS".into(), 0);
        house_pop_index.insert("CUBA".into(), 1);
        let player_keys = HashSet::new();
        let ally_keys = HashSet::new();

        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
            unit(3, SIDE_ENEMY, KIND_INFANTRY, 6, 6),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);

        let mut owner_by_unit = HashMap::new();
        // 1 Soviets→Cuba emits; 2 already Cuba skips; 3 unregistered transfers without event.
        owner_by_unit.insert(1, 0);
        owner_by_unit.insert(2, 1);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };

        assert_eq!(owner_by_unit.get(&1), Some(&1));
        assert_eq!(owner_by_unit.get(&2), Some(&1));
        assert_eq!(owner_by_unit.get(&3), Some(&1));
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }],
            "only prior different House emits OwnerChanged"
        );
        assert_eq!(locals.get(&4), Some(&true));

        // Same-owner / invalid house paths must stay silent.
        battle.clear_campaign_events();
        let secs2 = sections(&[
            ("ScriptTypes", &[("0", "sc2")]),
            ("sc2", &[("0", "20,2"), ("1", "20,99"), ("2", "39,8")]),
            ("TeamTypes", &[("0", "tm2")]),
            ("tm2", &[("Script", "sc2")]),
        ]);
        let mut teams2 = Teams::new(&secs2);
        let g2 = teams2.start("tm2", SIDE_ENEMY);
        teams2.attach(g2, 1);
        let mut locals2 = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams2, &mut battle, &mut locals2, &mut fx);
        };
        assert!(
            battle.campaign_events().is_empty(),
            "same house and invalid resolve must not emit OwnerChanged"
        );
        assert_eq!(locals2.get(&8), Some(&true));
    }

    #[test]
    fn change_house_owner_changed_absent_when_campaign_off() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "20,2"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(2, "CUBA".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("SOVIETS".into(), 0);
        house_pop_index.insert("CUBA".into(), 1);
        let player_keys = HashSet::new();
        let ally_keys = HashSet::new();

        let group = teams.start("tm", SIDE_ENEMY);
        // Campaign flag off: scenario_transfer no-ops; no OwnerChanged.
        let mut battle = Battle::new(
            40,
            40,
            vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4)],
            vec![false; 40 * 40],
        );
        teams.attach(group, 1);
        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert!(battle.campaign_events().is_empty());
        // Transfer failed → owner table unchanged; script still advanced.
        assert_eq!(owner_by_unit.get(&1), Some(&0));
        assert_eq!(locals.get(&1), Some(&true));
    }

    #[test]
    fn change_house_final_line_releases_for_replacement() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "20,0")]), // sole line → player house
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(0, "GREECE".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("GREECE".into(), 0);
        let mut player_keys = HashSet::new();
        player_keys.insert("GREECE".into());
        let ally_keys = HashSet::new();

        let first = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2)]);
        teams.attach(first, 1);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 1);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert!(!teams.busy(1), "final ChangeHouse must free TeamType.Max");
        assert!(!teams.groups.contains_key(&first));
        assert_eq!(battle.units()[0].side, SIDE_PLAYER);
        assert_eq!(owner_by_unit.get(&1), Some(&0));

        // Continuous replacement: a new instance can occupy the freed slot path.
        let again = teams.start("tm", SIDE_ENEMY);
        assert_ne!(again, 0);
        battle = campaign_battle(vec![unit(9, SIDE_ENEMY, KIND_INFANTRY, 3, 3)]);
        teams.attach(again, 9);
        owner_by_unit.insert(9, 1);
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert!(!teams.busy(9));
        assert_eq!(battle.units()[0].side, SIDE_PLAYER);
    }

    #[test]
    fn center_view_emits_camera_cue_from_first_living_member() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "34,5"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 8, 7),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        // Leader must be alive before fatal scenario_damage; kill_scenario_ids removes the dead.
        assert!(
            battle
                .units()
                .iter()
                .find(|u| u.id == 1)
                .is_some_and(|u| u.hp > 0),
            "lead member must be alive before removal"
        );
        for _ in 0..20 {
            battle.scenario_damage(8, 7, 100);
        }
        assert!(
            battle.units().iter().find(|u| u.id == 1).is_none(),
            "fatal scenario_damage must remove the lead member"
        );
        assert_eq!(battle.units().len(), 1, "only the second member remains");
        assert_eq!(battle.units()[0].id, 2);
        assert_eq!((battle.units()[0].x, battle.units()[0].y), (1, 1));
        assert!(battle.configure(2, mobile_spec(10)));
        assert!(battle.configure_motion(2, 100));
        battle.seed_infantry_spots(&[(2, 2)]);

        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner_by_unit = HashMap::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, 48);
        assert_eq!(cues[0].value, "5");
        assert_eq!(cues[0].x, Some(1));
        assert_eq!(cues[0].y, Some(1));
        assert_eq!(cues[0].camera_offset, (64, -64));
        assert_eq!(locals.get(&1), Some(&true));
    }

    #[test]
    fn flash_only_current_instance_members_not_sibling_teamtype() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "scFlash"), ("1", "scIdle")]),
            ("scFlash", &[("0", "50,12"), ("1", "5,5")]),
            ("scIdle", &[("0", "5,5")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scFlash")]),
        ]);
        // Two instances share TeamType id "tm"; only the flashing group's members light up.
        let mut teams = Teams::new(&secs);
        let flash_g = teams.start("tm", SIDE_ENEMY);
        let other_g = {
            let g = teams.start("tm", SIDE_ENEMY);
            if let Some(group) = teams.groups.get_mut(&g) {
                group.script = 1;
            }
            g
        };
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            unit(3, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
        ]);
        teams.attach(flash_g, 1);
        teams.attach(flash_g, 2);
        teams.attach(other_g, 3);

        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner_by_unit = HashMap::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        let tick = battle.tick_count();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert_eq!(flashes.flash_until(1), tick.saturating_add(12));
        assert_eq!(flashes.flash_until(2), tick.saturating_add(12));
        assert_eq!(
            flashes.flash_until(3),
            0,
            "sibling TeamType group must stay dark"
        );
        assert!(cues.is_empty(), "flash must not emit coordinate cues");
        assert!(teams.busy(1));
        assert!(teams.busy(3));
    }

    #[test]
    fn player_detach_drops_member_while_flash_and_house_stay_consistent() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "50,8"), ("1", "20,0"), ("2", "5,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let mut house_by_id = HashMap::new();
        house_by_id.insert(0, "GREECE".into());
        let mut house_pop_index = HashMap::new();
        house_pop_index.insert("GREECE".into(), 0);
        let mut player_keys = HashSet::new();
        player_keys.insert("GREECE".into());
        let ally_keys = HashSet::new();

        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
        ]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.detach(&[2]);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 1);
        owner_by_unit.insert(2, 1);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        let tick = battle.tick_count();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &house_by_id,
                house_pop_index: &house_pop_index,
                player_keys: &player_keys,
                ally_keys: &ally_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        assert_eq!(flashes.flash_until(1), tick.saturating_add(8));
        assert_eq!(flashes.flash_until(2), 0, "detached member must not flash");
        assert_eq!(owner_by_unit.get(&1), Some(&0));
        assert_eq!(
            owner_by_unit.get(&2),
            Some(&1),
            "detached keeps prior house"
        );
        assert_eq!(
            battle.units().iter().find(|u| u.id == 1).unwrap().side,
            SIDE_PLAYER
        );
        assert_eq!(
            battle.units().iter().find(|u| u.id == 2).unwrap().side,
            SIDE_ENEMY
        );
        assert!(teams.busy(1));
        assert!(!teams.busy(2));
    }

    fn quarters_building(cap: u8) -> rera21_sim::battle::Quarters {
        rera21_sim::battle::Quarters {
            capacity: cap,
            can_fire: false,
            red_percent: 25,
            map_garrison: true,
            ..rera21_sim::battle::Quarters::default()
        }
    }

    fn quarters_occupier() -> rera21_sim::battle::Quarters {
        rera21_sim::battle::Quarters {
            occupier: true,
            ..rera21_sim::battle::Quarters::default()
        }
    }

    /// Building 10 belongs to the civilian house 7, on the neutral side.
    fn named_building(side: u8, kind: u8, members: u32) -> (Teams, u32, Battle) {
        let mut teams = Teams::new(&sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "46,131072"), ("1", "39,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]));
        let group = teams.start("tm", side);
        let mut units: Vec<_> = (1..=members)
            .map(|id| unit(id, side, kind, 1 + id as i32, 8))
            .collect();
        units.push(unit(10, SIDE_NEUTRAL, KIND_BASE, 4, 4));
        units.push(unit(20, SIDE_PLAYER, KIND_INFANTRY, 30, 30));
        let mut battle = campaign_battle(units);
        battle.configure_mission_houses(Some(0), [(7, 7), (7, 5)]);
        battle.configure_mission_sight(false, [7]);
        battle.assign_mission_house(10, 7);
        assert!(battle.configure_quarters(10, quarters_building(2)));
        // Civilian buildings are authored with Insignificant=yes.
        assert!(battle.configure_search(
            10,
            rera21_sim::battle::SearchTraits {
                insignificant: true,
                ..Default::default()
            }
        ));
        for id in 1..=members {
            teams.attach(group, id);
        }
        (teams, group, battle)
    }

    fn step_named(teams: &mut Teams, battle: &mut Battle, locals: &mut HashMap<u32, bool>) {
        let (by_id, pop, keys) = (HashMap::new(), HashMap::new(), HashSet::new());
        let (mut owners, mut cues, mut cue_seq) = (HashMap::new(), Vec::new(), 0);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut fx = ScriptFx {
            owner_by_unit: &mut owners,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: battle.tick_count(),
            house_by_id: &by_id,
            house_pop_index: &pop,
            player_keys: &keys,
            ally_keys: &keys,
            deploy: None,
            support: None,
        };
        teams.tick_with_targets(battle, locals, &HashMap::from([(10, 0)]), &mut fx);
        battle.tick();
    }

    #[test]
    fn a_house_seats_its_own_people_in_the_building_its_script_names() {
        // The civilians are declared allies of the player and stand on that
        // side. Their building does not.
        let (mut teams, group, mut battle) = named_building(SIDE_ALLY, KIND_INFANTRY, 3);
        for id in 1..=3 {
            battle.assign_mission_house(id, 7);
            assert!(battle.configure_quarters(id, quarters_occupier()));
        }
        let mut locals = HashMap::new();
        for _ in 0..200 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        // Two seats, so one member waits outside with the line still open.
        assert_eq!(battle.passengers().filter(|p| p.0 == 10).count(), 2);
        assert!(teams.group_alive(group) && !locals.contains_key(&2));
        let building = battle.units().iter().find(|u| u.id == 10).unwrap();
        assert_eq!(building.side, SIDE_NEUTRAL);
        assert_eq!(battle.mission_house(10), Some(7));

        // Losing the building ends the line for whoever is left.
        battle.scenario_damage(4, 4, i32::MAX);
        for _ in 0..4 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert_eq!(locals.get(&2), Some(&true));
        assert!(!teams.groups.contains_key(&group));
    }

    #[test]
    fn an_attack_waypoint_on_a_building_names_that_building() {
        use rera21_sim::battle::Special;
        for engineers in [false, true] {
            let mut teams = Teams::new(&sections(&[
                ("Waypoints", &[("0", "4004")]),
                ("ScriptTypes", &[("0", "sc")]),
                ("sc", &[("0", "1,0"), ("1", "39,2")]),
                ("TeamTypes", &[("0", "tm")]),
                ("tm", &[("Script", "sc")]),
            ]));
            let group = teams.start("tm", SIDE_ENEMY);
            let (_, _, mut battle) = named_building(SIDE_ENEMY, KIND_INFANTRY, 2);
            for id in 1..=2 {
                teams.attach(group, id);
                battle.assign_mission_house(id, 5);
                if engineers {
                    let engineer = Special {
                        engineer: true,
                        ..Special::default()
                    };
                    assert!(battle.configure_special(id, engineer));
                } else {
                    assert!(battle.configure_quarters(id, quarters_occupier()));
                }
            }
            battle.scenario_damage(4, 4, 100);
            let hp = |b: &Battle| b.units().iter().find(|u| u.id == 10).map_or(0, |u| u.hp);
            let hurt = hp(&battle);
            let mut locals = HashMap::new();
            for _ in 0..200 {
                step_named(&mut teams, &mut battle, &mut locals);
            }
            let seated = battle.passengers().filter(|p| p.0 == 10).count();
            assert_eq!(seated, if engineers { 0 } else { 2 });
            assert_eq!(hp(&battle) > hurt, engineers);
            // Repairing it changes no owner, so the line stays with the second engineer.
            assert_eq!(locals.get(&2), (!engineers).then_some(&true));
        }
    }

    #[test]
    fn members_without_a_seat_walk_up_to_the_building_and_do_not_attack_it() {
        // Two seats for four members.
        let (mut teams, _, mut battle) = named_building(SIDE_ENEMY, KIND_INFANTRY, 4);
        for id in 1..=4 {
            battle.assign_mission_house(id, 5);
            assert!(battle.configure_quarters(id, quarters_occupier()));
        }
        let hp = |b: &Battle| b.units().iter().find(|u| u.id == 10).map(|u| u.hp);
        let full = hp(&battle);
        let mut locals = HashMap::new();
        step_named(&mut teams, &mut battle, &mut locals);
        assert!((1..=4).all(|id| battle.garrison_target_of(id) == Some(10)));
        for _ in 0..200 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert_eq!(battle.passengers().filter(|p| p.0 == 10).count(), 2);
        assert_eq!(battle.units().iter().filter(|u| u.id <= 4).count(), 2);
        assert!((1..=4).all(|id| battle.garrison_target_of(id).is_none()));
        assert_eq!(hp(&battle), full);
    }

    #[test]
    fn an_interrupted_member_goes_back_to_the_named_building() {
        let (mut teams, _, mut battle) = named_building(SIDE_ALLY, KIND_INFANTRY, 1);
        battle.assign_mission_house(1, 7);
        assert!(battle.configure_quarters(1, quarters_occupier()));
        let mut locals = HashMap::new();
        step_named(&mut teams, &mut battle, &mut locals);
        assert_eq!(battle.garrison_target_of(1), Some(10));
        battle.script_stop(SIDE_ALLY, &[1]);
        assert_eq!(battle.garrison_target_of(1), None);
        for _ in 0..200 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert!(battle.is_carried(1));
        assert_eq!(locals.get(&2), Some(&true));
    }

    #[test]
    fn a_building_that_changes_hands_ends_the_line_that_named_it() {
        use rera21_sim::battle::{Quarters, Special};
        let holder = |b: &Battle| b.units().iter().find(|u| u.id == 10).map(|u| u.side);
        // One member claims the building. The others have the next line to do.
        let (mut teams, _, mut battle) = named_building(SIDE_ENEMY, KIND_INFANTRY, 3);
        assert!(battle.configure_quarters(10, Quarters::default()));
        let (mut site, mut engineer) = (Special::default(), Special::default());
        site.capturable = true;
        engineer.engineer = true;
        assert!(battle.configure_special(10, site) && battle.configure_special(1, engineer));
        for id in 1..=3 {
            battle.assign_mission_house(id, 5);
        }
        let mut locals = HashMap::new();
        let mut steps = 0;
        while holder(&battle) == Some(SIDE_NEUTRAL) {
            assert!(steps < 200 && locals.is_empty());
            step_named(&mut teams, &mut battle, &mut locals);
            steps += 1;
        }
        assert_eq!(holder(&battle), Some(SIDE_ENEMY));
        for _ in 0..2 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert_eq!(locals.get(&2), Some(&true));

        // Passing to another civilian house also ends it, and the attackers stop.
        // The building is unarmed, so nobody has a reason to shoot back.
        let (mut teams, _, mut battle) = named_building(SIDE_ENEMY, KIND_TANK, 2);
        let mut unarmed = mobile_spec(0);
        unarmed.max_hp = default_hp(KIND_BASE);
        assert!(battle.configure(10, unarmed));
        for id in 1..=2 {
            battle.assign_mission_house(id, 5);
        }
        let mut locals = HashMap::new();
        let full = battle.units().iter().find(|u| u.id == 10).unwrap().hp;
        let hp = |b: &Battle| b.units().iter().find(|u| u.id == 10).map_or(0, |u| u.hp);
        while hp(&battle) == full {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert!(locals.is_empty());
        battle.assign_mission_house(10, 8);
        for _ in 0..2 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert_eq!(locals.get(&2), Some(&true));
        // Shots under way may still land.
        for _ in 0..30 {
            battle.tick();
        }
        let left = hp(&battle);
        for _ in 0..100 {
            battle.tick();
        }
        assert_eq!(hp(&battle), left);
    }

    #[test]
    fn the_first_guest_ends_the_line_and_the_others_still_walk_in() {
        let (mut teams, _, mut battle) = named_building(SIDE_ENEMY, KIND_INFANTRY, 2);
        for id in 1..=2 {
            battle.assign_mission_house(id, 5);
            assert!(battle.configure_quarters(id, quarters_occupier()));
        }
        let seated = |b: &Battle| b.passengers().filter(|p| p.0 == 10).count();
        let mut locals = HashMap::new();
        let mut line_ended_at = None;
        for _ in 0..200 {
            step_named(&mut teams, &mut battle, &mut locals);
            if locals.contains_key(&2) {
                line_ended_at.get_or_insert(seated(&battle));
            }
        }
        assert_eq!((line_ended_at, seated(&battle)), (Some(1), 2));
        // The building now belongs to the house of its guests.
        assert_eq!(battle.mission_house(10), Some(5));
    }

    #[test]
    fn a_hostile_team_attacks_the_civilian_building_its_script_names() {
        let (mut teams, _, mut battle) = named_building(SIDE_ENEMY, KIND_TANK, 2);
        for id in 1..=2 {
            battle.assign_mission_house(id, 5);
        }
        let full = battle.units().iter().find(|u| u.id == 10).unwrap().hp;
        let mut locals = HashMap::new();
        for _ in 0..200 {
            battle.tick();
        }
        let hp = |b: &Battle| b.units().iter().find(|u| u.id == 10).map_or(0, |u| u.hp);
        assert_eq!(hp(&battle), full, "no unit picks a civilian target");
        for _ in 0..200 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert!(hp(&battle) < full);
        // An alliance declared by the attackers ends it.
        battle.set_house_alliance(5, 7, true);
        for _ in 0..5 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        let held = hp(&battle);
        for _ in 0..100 {
            step_named(&mut teams, &mut battle, &mut locals);
        }
        assert_eq!(hp(&battle), held);
    }

    #[test]
    fn enter_nearest_non_player_detaches_walks_in_and_releases_instance() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(10, SIDE_NEUTRAL, KIND_BASE, 4, 4),
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 3, 4),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0), // keep campaign roster non-empty
        ]);
        assert!(battle.configure_quarters(10, quarters_building(3)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        teams.attach(group, 1);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 1);
        // Neutral shelter: no building owner required.
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(battle.garrison_target_of(1), Some(10));
        assert!(!teams.busy(1), "success detaches and frees TeamType.Max");
        assert!(!teams.groups.contains_key(&group));
        // Player APIs stay gated.
        assert!(!battle.can_garrison(&[1], 10));
        battle.tick();
        assert!(battle.is_carried(1));
        assert_eq!(
            battle.units().iter().find(|u| u.id == 10).unwrap().side,
            SIDE_ENEMY
        );
    }

    #[test]
    fn enter_nearest_same_side_different_house_rejected_no_guess() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0"), ("1", "39,4")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(20, SIDE_ENEMY, KIND_BASE, 4, 4),
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 3, 4),
        ]);
        assert!(battle.configure_quarters(20, quarters_building(3)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        teams.attach(group, 1);

        let mut owner_by_unit = HashMap::new();
        battle.assign_mission_house(1, 0); // House A
        battle.assign_mission_house(20, 1); // House B — same side, different House
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert!(battle.garrison_target_of(1).is_none());
        assert!(teams.busy(1), "no target keeps member for wait");
        // Wait one tick then continue.
        battle.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(locals.get(&4), Some(&true));
    }

    #[test]
    fn enter_nearest_center_tie_breaks_to_larger_id() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        // Equal foundation-center distance from (4,4): buildings at (2,4) and (6,4).
        let mut battle = campaign_battle(vec![
            unit(5, SIDE_NEUTRAL, KIND_BASE, 2, 4),
            unit(9, SIDE_NEUTRAL, KIND_BASE, 6, 4),
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
        ]);
        assert!(battle.configure_quarters(5, quarters_building(2)));
        assert!(battle.configure_quarters(9, quarters_building(2)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        teams.attach(group, 1);
        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(
            battle.garrison_target_of(1),
            Some(9),
            "equal distance prefers larger building id"
        );
    }

    #[test]
    fn enter_nearest_half_cell_center_prefers_closer_not_larger_id() {
        // Occupier at (4,4); id=9 is 2×1 at (1,4) → 2.5 cells left; id=5 is 1×1 at
        // (6,4) → 2 cells right. Floor ((x+w/2)*256) ties and wrongly picks id=9.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(9, SIDE_NEUTRAL, KIND_BASE, 1, 4),
            unit(5, SIDE_NEUTRAL, KIND_BASE, 6, 4),
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
        ]);
        assert!(
            battle.reserve_structure(9, 2, 1),
            "bind real 2×1 foundation for id=9"
        );
        assert!(
            battle.reserve_structure(5, 1, 1),
            "bind real 1×1 foundation for id=5"
        );
        assert_eq!(battle.structure_size(9), Some((2, 1)));
        assert_eq!(battle.structure_size(5), Some((1, 1)));
        assert!(battle.configure_quarters(9, quarters_building(2)));
        assert!(battle.configure_quarters(5, quarters_building(2)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        teams.attach(group, 1);
        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(
            battle.garrison_target_of(1),
            Some(5),
            "half-cell centers: closer 1×1 (id=5) beats farther 2×1 (id=9)"
        );
    }

    #[test]
    fn flash_param_zero_click_pulse_instance_bound_only() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "scFlash"), ("1", "scIdle")]),
            ("scFlash", &[("0", "50,0"), ("1", "5,5")]),
            ("scIdle", &[("0", "5,5")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "scFlash")]),
        ]);
        let mut teams = Teams::new(&secs);
        let flash_g = teams.start("tm", SIDE_ENEMY);
        let other_g = {
            let g = teams.start("tm", SIDE_ENEMY);
            if let Some(group) = teams.groups.get_mut(&g) {
                group.script = 1;
            }
            g
        };
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            unit(3, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
        ]);
        teams.attach(flash_g, 1);
        teams.attach(flash_g, 2);
        teams.attach(other_g, 3);

        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner_by_unit = HashMap::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        let tick = battle.tick_count();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        };
        // Param 0 arms a one-tick exclusive click pulse (not a map-duration extend).
        assert_eq!(flashes.flash_until(1), tick.saturating_add(1));
        assert_eq!(flashes.flash_until(2), tick.saturating_add(1));
        assert_eq!(
            flashes.flash_until(3),
            0,
            "sibling TeamType instance must stay dark on param-0 pulse"
        );
        assert!(cues.is_empty(), "flash must not emit coordinate cues");
    }

    #[test]
    fn enter_nearest_mixed_members_capacity_and_no_target() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0"), ("1", "39,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(10, SIDE_NEUTRAL, KIND_BASE, 5, 5),
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 5),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 6, 5),
            unit(3, SIDE_ENEMY, KIND_TANK, 3, 5), // cannot garrison
        ]);
        assert!(battle.configure_quarters(10, quarters_building(1)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        assert!(battle.configure_quarters(2, quarters_occupier()));
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);

        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        owner_by_unit.insert(2, 0);
        owner_by_unit.insert(3, 0);
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        // Both occupiers go for the only seat and leave the team. The tank stays.
        assert_eq!(battle.garrison_target_of(1), Some(10));
        assert_eq!(battle.garrison_target_of(2), Some(10));
        assert!(battle.garrison_target_of(3).is_none());
        assert!(teams.busy(3));
        assert!(!teams.busy(1) && !teams.busy(2));

        battle.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(
            locals.get(&8),
            Some(&true),
            "remainders continue after wait"
        );

        // Pure no-target: 60–63 must not be treated as 64.
        // Miss waits one tick (facility enter / enter-nearest contract), then advances.
        let secs2 = sections(&[
            ("ScriptTypes", &[("0", "sc2")]),
            ("sc2", &[("0", "60,0"), ("1", "39,2")]),
            ("TeamTypes", &[("0", "tm2")]),
            ("tm2", &[("Script", "sc2")]),
        ]);
        let mut teams2 = Teams::new(&secs2);
        let g2 = teams2.start("tm2", SIDE_ENEMY);
        let mut b2 = campaign_battle(vec![unit(7, SIDE_ENEMY, KIND_INFANTRY, 1, 1)]);
        teams2.attach(g2, 7);
        let mut owners2 = HashMap::new();
        let mut flashes2 = super::super::flashes::Flashes::new();
        let mut cues2 = Vec::new();
        let mut cue_seq2 = 0u32;
        let mut locals2 = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owners2,
                flashes: &mut flashes2,
                cues: &mut cues2,
                cue_seq: &mut cue_seq2,
                tick: b2.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams2, &mut b2, &mut locals2, &mut fx);
        }
        assert!(
            b2.garrison_target_of(7).is_none(),
            "action 60 must not enter nearest"
        );
        assert!(teams2.busy(7), "no grinder target keeps member for wait");
        assert!(!locals2.contains_key(&2));
        b2.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owners2,
                flashes: &mut flashes2,
                cues: &mut cues2,
                cue_seq: &mut cue_seq2,
                tick: b2.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams2, &mut b2, &mut locals2, &mut fx);
        }
        assert_eq!(locals2.get(&2), Some(&true));
    }

    #[test]
    fn enter_nearest_player_rejects_enemy_shelter() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "64,0"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(10, SIDE_ENEMY, KIND_BASE, 4, 4),
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
        ]);
        assert!(battle.configure_quarters(10, quarters_building(3)));
        assert!(battle.configure_quarters(1, quarters_occupier()));
        teams.attach(group, 1);
        let mut owner_by_unit = HashMap::new();
        owner_by_unit.insert(1, 0);
        owner_by_unit.insert(10, 1);
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut locals = HashMap::new();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert!(battle.garrison_target_of(1).is_none());
        assert!(!battle.can_garrison(&[1], 10));
        battle.tick();
        {
            let mut fx = ScriptFx {
                owner_by_unit: &mut owner_by_unit,
                flashes: &mut flashes,
                cues: &mut cues,
                cue_seq: &mut cue_seq,
                tick: battle.tick_count(),
                house_by_id: &empty_by_id,
                house_pop_index: &empty_pop,
                player_keys: &empty_keys,
                ally_keys: &empty_keys,
                deploy: None,
                support: None,
            };
            run_fx(&mut teams, &mut battle, &mut locals, &mut fx);
        }
        assert_eq!(locals.get(&1), Some(&true));
    }

    #[test]
    fn force_facing_zero_step_infantry_then_move_not_blocked() {
        let secs = sections(&[
            ("Waypoints", &[("0", "2002")]), // (2,2)
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "42,2"), // ForceFacing east octant
                    ("1", "3,0"),  // MoveToWaypoint
                    ("2", "39,1"), // set local when move line advances
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0)]);
        assert!(battle.configure_body_turn(1, 0));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        // Snap facing and advance to move in the same script step.
        teams.tick(&mut battle, &mut locals);
        assert!(battle.body_turn_idle(1));
        assert_eq!(battle.scripted_body_yaw32(1), Some(270 * 32));
        assert!(
            !battle.order_idle(1),
            "move must issue after zero-ROT facing"
        );
        for _ in 0..MOVE_TIMEOUT_TICKS {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            if locals.get(&1) == Some(&true) {
                return;
            }
        }
        panic!("zero-step ForceFacing must not block the following move");
    }

    #[test]
    fn force_facing_slow_vehicle_waits_without_redispatch() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "42,4"), // face south
                    ("1", "39,9"),
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 8, 8),
        ]);
        // Keep the match open (two sides) while the tank turns.
        const STEP: u16 = 8 * 45;
        assert!(battle.configure_body_turn(1, STEP));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.body_turn_idle(1));
        assert!(!locals.contains_key(&9), "must wait for the turn");
        let yaw_after_issue = battle.scripted_body_yaw32(1);
        // Second script tick without battle.tick must not re-apply / snap.
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            battle.scripted_body_yaw32(1),
            yaw_after_issue,
            "completed members must not be re-turned without a sim step"
        );
        for _ in 0..32 {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            if locals.get(&9) == Some(&true) {
                assert!(battle.body_turn_idle(1));
                assert_eq!(battle.scripted_body_yaw32(1), Some(180 * 32));
                return;
            }
        }
        panic!("slow ForceFacing must complete and advance");
    }

    #[test]
    fn force_facing_member_detach_does_not_stuck_team() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "42,4"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 1, 1),
            unit(2, SIDE_ENEMY, KIND_TANK, 2, 1),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 9, 9),
        ]);
        const STEP: u16 = 45; // slow so the line is still Turning when we detach
        assert!(battle.configure_body_turn(1, STEP));
        assert!(battle.configure_body_turn(2, STEP));
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.body_turn_idle(1));
        teams.detach(&[1]);
        // Remaining member continues; detached must not block the group.
        for _ in 0..200 {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
            if locals.get(&3) == Some(&true) {
                assert!(!teams.busy(1), "detached member leaves the group");
                assert!(battle.body_turn_idle(2));
                return;
            }
        }
        panic!("member detach must not stuck ForceFacing");
    }

    #[test]
    fn force_facing_preserves_independent_turret_and_old_idle_path() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "42,2"), ("1", "5,1")]), // face then guard
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 5),
        ]);
        const STEP: u16 = 8 * 45;
        assert!(battle.configure_turret(1, STEP, [false, false], [false, false]));
        assert!(battle.configure_body_turn(1, 0));
        assert!(battle.seed_turret(1, 0));
        let barrel0 = battle.turret_yaw32(1).unwrap();
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(battle.scripted_body_yaw32(1), Some(270 * 32));
        assert_eq!(
            battle.turret_yaw32(1),
            Some(barrel0),
            "ForceFacing must not force-sync the barrel"
        );
        // Guard line entered; turret idle return-to-body still uses hull.
        assert!(matches!(
            teams.groups.get(&group).map(|g| g.phase),
            Some(Phase::Guarding { .. })
        ));
    }

    #[test]
    fn force_facing_non_campaign_does_not_stuck() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "42,4"), ("1", "39,5")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = Battle::new(
            40,
            40,
            vec![
                unit(1, SIDE_ENEMY, KIND_TANK, 1, 1),
                unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            ],
            vec![false; 40 * 40],
        );
        // Deliberately not campaign: script_force_facing is a no-op.
        assert!(battle.configure_body_turn(1, 8 * 45));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            locals.get(&5),
            Some(&true),
            "non-campaign facing must advance without sticking"
        );
        assert_eq!(battle.scripted_body_yaw32(1), None);
    }

    fn mobile_spec(speed: u16) -> rera21_sim::battle::UnitSpec {
        rera21_sim::battle::UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    fn wait_local(
        teams: &mut Teams,
        battle: &mut Battle,
        locals: &mut HashMap<u32, bool>,
        key: u32,
    ) {
        for _ in 0..MOVE_TIMEOUT_TICKS {
            battle.tick();
            teams.tick(battle, locals);
            if locals.get(&key) == Some(&true) {
                return;
            }
        }
        panic!("script local {key} must advance");
    }

    #[test]
    fn panic_scatter_unpanic_multi_member_from_script_entry() {
        // 19 Panic → 21 Scatter → 41 Unpanic → set local via real TeamTypes entry.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[("0", "19,0"), ("1", "21,0"), ("2", "41,0"), ("3", "39,7")],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(11);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 5, 4),
            unit(3, SIDE_ENEMY, KIND_TANK, 6, 4),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(12)));
        assert!(battle.configure(2, mobile_spec(12)));
        assert!(battle.configure(3, mobile_spec(12)));
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);
        let mut locals = HashMap::new();

        // Panic line: infantry flagged, movers issued once.
        teams.tick(&mut battle, &mut locals);
        assert!(battle.unit_panicked(1));
        assert!(battle.unit_panicked(2));
        assert!(
            !battle.unit_panicked(3),
            "vehicles must not take script panic"
        );
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::Scattering)
            ),
            "panic must wait on issued movers"
        );
        // Second script tick without battle step must not re-issue / clear orders.
        let busy1 = !battle.order_idle(1);
        let busy2 = !battle.order_idle(2);
        teams.tick(&mut battle, &mut locals);
        assert_eq!(!battle.order_idle(1), busy1);
        assert_eq!(!battle.order_idle(2), busy2);

        wait_local(&mut teams, &mut battle, &mut locals, 7);
        assert!(
            !battle.unit_panicked(1),
            "Unpanic must clear infantry panic"
        );
        assert!(!battle.unit_panicked(2));
        assert!(!battle.unit_panicked(3));
        assert!(battle.order_idle(1));
        assert!(battle.order_idle(2));
        assert!(battle.order_idle(3));
    }

    #[test]
    fn scatter_completes_then_advances_without_forced_delay() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(3);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(8)));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.order_idle(1));
        assert!(!locals.contains_key(&3));
        let start = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y));
        wait_local(&mut teams, &mut battle, &mut locals, 3);
        let end = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y));
        assert_ne!(start, end, "scatter must move off the start cell");
        assert!(battle.order_idle(1));
    }

    #[test]
    fn panic_vehicle_does_not_overspeed_while_infantry_does() {
        // Seed 0: infantry (2,2)→(3,2) and tank (6,2)→(7,2) are both ortho.
        // speed=12 / scale=100: panic pace 24 → stride 5; vehicle pace 12 → 9.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "19,0"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(0);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(2, SIDE_ENEMY, KIND_TANK, 6, 2),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(12)));
        assert!(battle.configure(2, mobile_spec(12)));
        assert!(battle.configure_motion(1, 100));
        assert!(battle.configure_motion(2, 100));
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(battle.unit_panicked(1));
        assert!(!battle.unit_panicked(2));
        // Drive one sim step so strides commit under panic.
        battle.tick();
        let inf_pos = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y));
        let tank_pos = battle
            .units()
            .iter()
            .find(|u| u.id == 2)
            .map(|u| (u.x, u.y));
        assert_eq!(inf_pos, Some((3, 2)));
        assert_eq!(tank_pos, Some((7, 2)));
        let inf_stride = battle.stride_ticks(1);
        let tank_stride = battle.stride_ticks(2);
        assert_eq!(inf_stride, 5, "panicked infantry ortho stride");
        assert_eq!(tank_stride, 9, "vehicle ortho stride without panic");
        assert!(
            inf_stride < tank_stride,
            "panicked infantry stride {inf_stride} must be shorter than vehicle {tank_stride}"
        );
        assert!(
            !battle.unit_panicked(2),
            "vehicles must not take script panic"
        );
        wait_local(&mut teams, &mut battle, &mut locals, 1);
        assert!(!battle.unit_panicked(2));
    }

    #[test]
    fn scatter_no_cell_or_fly_advances_without_stuck() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,4")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(9, SIDE_PLAYER, KIND_BASE, 8, 8),
        ]);
        assert!(battle.configure(1, mobile_spec(8)));
        assert!(battle.set_mobility(1, rera21_sim::battle::MOBILITY_FLY));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            locals.get(&4),
            Some(&true),
            "fly / no-cell scatter must advance same step"
        );
        assert!(battle.order_idle(1));
    }

    #[test]
    fn scatter_member_detach_does_not_stuck_team() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(2);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 4, 3),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(4)));
        assert!(battle.configure(2, mobile_spec(4)));
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(matches!(
            teams.groups.get(&group).map(|g| g.phase),
            Some(Phase::Scattering)
        ));
        teams.detach(&[1]);
        wait_local(&mut teams, &mut battle, &mut locals, 8);
        assert!(!teams.busy(1));
        assert!(teams.busy(2) || locals.get(&8) == Some(&true));
    }

    #[test]
    fn same_script_seed_replays_scatter_trajectory() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let run = |seed: u32| -> Vec<(i32, i32)> {
            let mut teams = Teams::new(&secs);
            teams.set_script_seed(seed);
            let group = teams.start("tm", SIDE_ENEMY);
            let mut battle = campaign_battle(vec![
                unit(1, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
                unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
            ]);
            assert!(battle.configure(1, mobile_spec(8)));
            teams.attach(group, 1);
            let mut locals = HashMap::new();
            let mut path = Vec::new();
            path.push(
                battle
                    .units()
                    .iter()
                    .find(|u| u.id == 1)
                    .map(|u| (u.x, u.y))
                    .unwrap(),
            );
            teams.tick(&mut battle, &mut locals);
            for _ in 0..MOVE_TIMEOUT_TICKS {
                battle.tick();
                let pos = battle
                    .units()
                    .iter()
                    .find(|u| u.id == 1)
                    .map(|u| (u.x, u.y))
                    .unwrap();
                if path.last() != Some(&pos) {
                    path.push(pos);
                }
                teams.tick(&mut battle, &mut locals);
                if locals.get(&2) == Some(&true) {
                    break;
                }
            }
            assert_eq!(locals.get(&2), Some(&true));
            path
        };
        let a = run(77);
        let b = run(77);
        assert_eq!(a, b, "identical seeds must replay the same scatter path");
        let _other = run(78); // different seed consumes its own stream; no path claim
    }

    #[test]
    fn unpanic_recovers_without_issuing_move() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "19,0"), ("1", "41,0"), ("2", "39,6")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(9);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(8)));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(battle.unit_panicked(1));
        wait_local(&mut teams, &mut battle, &mut locals, 6);
        assert!(
            !battle.unit_panicked(1),
            "41 must clear panic after scatter settles"
        );
        let pos = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y));
        // Unpanic itself issues no further move after recovery.
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            battle
                .units()
                .iter()
                .find(|u| u.id == 1)
                .map(|u| (u.x, u.y)),
            pos
        );
        assert!(battle.order_idle(1));
    }

    #[test]
    fn panic_holds_until_scaled_stride_before_unpanic_local() {
        // 19 Panic → 41 Unpanic → set local. Seed 0 prefers ortho east (5,4).
        // Keep the same quadrant at both ends so the leg is exactly one cell.
        // Panic doubles the speed. Integer movement advances 51 leptons per
        // tick, leaving one lepton for the arrival check on the sixth update.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "19,0"), ("1", "41,0"), ("2", "39,11")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(0);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(10)));
        assert!(battle.configure_motion(1, 100));
        battle.seed_infantry_spots(&[(1, 2)]);
        assert_eq!(battle.unit_sub_cell(1), Some(2));
        teams.attach(group, 1);
        let mut locals = HashMap::new();

        teams.tick(&mut battle, &mut locals);
        assert!(battle.unit_panicked(1));
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::Scattering)
            ),
            "panic must enter Scattering while the mover is in flight"
        );
        assert!(!locals.contains_key(&11));

        // Reserving the next cell does not complete the walk.
        battle.tick();
        let pos = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y))
            .unwrap();
        assert_eq!(pos, (5, 4), "seed 0 must pick the east ortho cell");
        assert_eq!(battle.unit_sub_cell(1), Some(2));
        assert_eq!(
            battle.stride_ticks(1),
            256_u16.div_ceil(51),
            "panic should double the pace for the entire stride"
        );
        assert!(
            battle.script_scatter_pending(1),
            "arrival tick must stay pending while last stride cools"
        );

        // Script tick during cool must not clear panic or set the local.
        teams.tick(&mut battle, &mut locals);
        assert!(
            battle.unit_panicked(1),
            "panic must hold through stride cool"
        );
        assert!(
            !locals.contains_key(&11),
            "local must wait until scatter pending clears"
        );
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::Scattering)
            ),
            "must remain Scattering until stride completes"
        );

        wait_local(&mut teams, &mut battle, &mut locals, 11);
        assert!(
            !battle.unit_panicked(1),
            "41 clears panic only after settle"
        );
        assert!(!battle.script_scatter_pending(1));
        assert_eq!(battle.stride_ticks(1), 0);
        assert!(battle.order_idle(1));
    }

    #[test]
    fn scatter_height_blocked_ground_advances_without_stuck() {
        // Ground member with every neighbour height-blocked: no cell → same-step advance.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,12")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        assert!(battle.configure(1, mobile_spec(8)));
        let mut levels = vec![0u8; 40 * 40];
        levels[2 * 40 + 2] = 2;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let x = (2 + dx) as usize;
                let y = (2 + dy) as usize;
                levels[y * 40 + x] = 4; // abs delta 2 → ineligible
            }
        }
        assert!(battle.set_ground_levels(levels));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        let start = battle
            .units()
            .iter()
            .find(|u| u.id == 1)
            .map(|u| (u.x, u.y));
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            locals.get(&12),
            Some(&true),
            "height-blocked ground scatter must advance same step"
        );
        assert!(battle.order_idle(1));
        assert_eq!(
            battle
                .units()
                .iter()
                .find(|u| u.id == 1)
                .map(|u| (u.x, u.y)),
            start,
            "no destination must leave the unit unmoved"
        );
    }

    #[test]
    fn scatter_finished_member_guard_does_not_block_peers() {
        // Faster mover settles first; a follow-up Attack (auto Guard path) without
        // in-transit stride must not hold the shared Scatter line for the peer.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "21,0"), ("1", "39,13")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_script_seed(3);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 8, 3),
            unit(9, SIDE_PLAYER, KIND_BASE, 20, 20),
        ]);
        // Armed so a post-settle Attack can stick (unarmed configure rejects engage).
        assert!(battle.configure(
            1,
            rera21_sim::battle::UnitSpec {
                max_hp: 100,
                targets: rera21_sim::battle::TARGETS_GROUND,
                range_256: 40 * 256,
                damage: 10,
                rof: 15,
                speed: 20,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(battle.configure(2, mobile_spec(4)));
        assert!(battle.configure_motion(1, 100));
        assert!(battle.configure_motion(2, 100));
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(matches!(
            teams.groups.get(&group).map(|g| g.phase),
            Some(Phase::Scattering)
        ));

        // Drain the fast mover; leave the slow one still pending.
        let mut fast_settled = false;
        for _ in 0..64 {
            battle.tick();
            if !battle.script_scatter_pending(1) && battle.script_scatter_pending(2) {
                fast_settled = true;
                break;
            }
        }
        assert!(
            fast_settled,
            "fast mover must settle while slow peer is still pending"
        );
        // Finished member acquires a non-Move order with no last-stride cool.
        battle.script_attack(SIDE_ENEMY, &[1], 9);
        assert!(
            !battle.order_idle(1),
            "finished member must be busy on a non-scatter order"
        );
        assert!(
            !battle.script_scatter_pending(1),
            "Attack without stride cool must not count as scatter-pending"
        );
        assert!(battle.script_scatter_pending(2));

        teams.tick(&mut battle, &mut locals);
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::Scattering)
            ),
            "peer still moving must keep Scattering"
        );
        assert!(!locals.contains_key(&13));

        wait_local(&mut teams, &mut battle, &mut locals, 13);
        assert!(!battle.script_scatter_pending(2));
    }

    fn brace_spec() -> rera21_sim::battle::UnitSpec {
        rera21_sim::battle::UnitSpec {
            max_hp: 100,
            targets: rera21_sim::battle::TARGETS_GROUND,
            range_256: 3 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(rera21_sim::battle::WeaponSpec {
                targets: rera21_sim::battle::TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 25,
                rof: 14,
                verses: [1000; 11],
            }),
        }
    }

    fn ready_script_brace(battle: &mut Battle, id: u32) {
        assert!(battle.configure(id, brace_spec()));
        assert!(battle.configure_ballistics(
            id,
            rera21_sim::battle::Ballistics {
                style: 0,
                speed_256: 0,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"PRIMARY\0\0\0\0\0\0\0\0\0",
                ..Default::default()
            },
            rera21_sim::battle::Ballistics {
                style: 1,
                speed_256: 256,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"SECOND\0\0\0\0\0\0\0\0\0\0",
                ..Default::default()
            },
        ));
        assert!(battle.configure_stance(id, true));
    }

    #[test]
    fn deploy_two_lines_toggle_back_then_continue() {
        // Opcode 9 is a toggle: ALL08 depends on a second Deploy undeploying.
        // Guard(1s) separates the lines so the braced state is observable.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[("0", "9,0"), ("1", "5,1"), ("2", "9,0"), ("3", "39,21")],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2)]);
        ready_script_brace(&mut battle, 1);
        teams.attach(group, 1);
        let mut locals = HashMap::new();

        teams.tick(&mut battle, &mut locals);
        assert!(battle.is_deployed(1), "first Deploy braces infantry");
        assert!(!locals.contains_key(&21));
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::Guarding { .. })
            ),
            "must wait on Guard before the second Deploy"
        );

        for _ in 0..TICKS_PER_SECOND {
            battle.tick();
            teams.tick(&mut battle, &mut locals);
        }
        assert!(battle.is_deployed(1));
        assert_eq!(teams.groups[&group].phase, Phase::JumpPending { index: 2 });
        assert!(!locals.contains_key(&21));
        battle.tick();
        teams.tick(&mut battle, &mut locals);
        assert!(!battle.is_deployed(1), "second Deploy packs infantry");
        assert_eq!(
            locals.get(&21),
            Some(&true),
            "must continue past both Deploy lines"
        );
        assert!(!teams.busy(1), "script end releases binding");
    }

    #[test]
    fn deploy_side_detach_and_death_keep_survivors_actionable() {
        // Guard keeps the instance alive so binding assertions stay meaningful.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "9,0"), ("1", "39,8"), ("2", "5,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            unit(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            unit(4, SIDE_PLAYER, KIND_INFANTRY, 4, 1), // wrong side — skipped
        ]);
        ready_script_brace(&mut battle, 1);
        ready_script_brace(&mut battle, 2);
        ready_script_brace(&mut battle, 3);
        ready_script_brace(&mut battle, 4);
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);
        teams.attach(group, 4);

        // Player takeover: selected member leaves the team before Deploy issues.
        teams.detach(&[2]);
        assert!(!teams.busy(2));

        // Death before the Deploy tick: prune must drop the corpse cleanly.
        for _ in 0..20 {
            battle.scenario_damage(3, 1, 100);
        }
        assert!(
            battle.units().iter().find(|u| u.id == 3).is_none(),
            "member 3 must be removed before Deploy"
        );

        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);

        assert!(
            battle.is_deployed(1),
            "surviving same-side bound member must Deploy"
        );
        assert!(
            !battle.is_deployed(2),
            "player-taken member must not receive script Deploy"
        );
        assert!(
            !battle.is_deployed(4),
            "wrong-side roster entry must not Deploy under enemy group"
        );
        assert_eq!(locals.get(&8), Some(&true));
        assert!(teams.busy(1), "survivor stays bound through Guard");
        assert!(!teams.busy(2));
        assert!(!teams.busy(3), "dead member must leave binding");
        assert!(
            teams
                .groups
                .get(&group)
                .is_some_and(|g| g.deploy_retry.is_empty()),
            "death/detach must leave retry set empty without context"
        );
    }

    #[test]
    fn deploy_without_context_skips_vehicle_infantry_still_continues() {
        // No ScriptDeploy mock: vehicles without context must not block the line.
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "9,0"), ("1", "39,5")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ALLY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ALLY, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_ALLY, KIND_TANK, 2, 1),
        ]);
        ready_script_brace(&mut battle, 1);
        teams.attach(group, 1);
        teams.attach(group, 2);
        let mut locals = HashMap::new();

        teams.tick(&mut battle, &mut locals);
        assert!(
            battle.is_deployed(1),
            "ally infantry Deploy uses script_toggle_stance"
        );
        assert_eq!(
            locals.get(&5),
            Some(&true),
            "vehicle without deploy context must not hold the line"
        );
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                None | Some(Phase::Ready)
            ) || !teams.groups.contains_key(&group),
            "no Deploying wait without vehicle refusal"
        );
        assert!(
            teams
                .groups
                .get(&group)
                .is_none_or(|g| g.deploy_retry.is_empty())
        );
    }

    #[test]
    fn follow_moves_to_peer_and_advances_when_none() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "10,0"), ("1", "39,7")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
        ]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| &g.phase),
                Some(Phase::Moving { x: 5, y: 0, .. })
            ),
            "FollowFriendlies must target the living same-side peer cell"
        );
        // No-target: lone member advances past follow without inventing a cell.
        let secs2 = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "10,0"), ("1", "39,8")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams2 = Teams::new(&secs2);
        let g2 = teams2.start("tm", SIDE_PLAYER);
        let mut battle2 = campaign_battle(vec![unit(9, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        teams2.attach(g2, 9);
        let mut locals2 = HashMap::new();
        teams2.tick(&mut battle2, &mut locals2);
        assert_eq!(
            locals2.get(&8),
            Some(&true),
            "missing follow peer must advance, not empty-spin"
        );
    }

    #[test]
    fn wait_until_full_holds_then_continues_and_vanished_ends() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "43,0"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            unit(10, SIDE_PLAYER, KIND_TANK, 3, 0),
        ]);
        assert!(battle.configure_lift(1, 0, 1, 1));
        assert!(battle.configure_lift(2, 0, 1, 1));
        assert!(battle.configure_lift(10, 2, 1, 1));
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 10);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| g.phase),
                Some(Phase::WaitingFull)
            ),
            "vacancies must hold WaitUntilFullyLoaded"
        );
        assert!(
            locals.get(&3).is_none(),
            "must not advance while seats remain"
        );
        // Fill the carrier; next tick must continue.
        assert!(battle.script_load(SIDE_PLAYER, &[1, 2, 10], true));
        teams.tick(&mut battle, &mut locals);
        assert_eq!(
            locals.get(&3),
            Some(&true),
            "full load must release the wait and continue"
        );

        // Vanished members while waiting: team ends, no empty spin.
        let mut teams2 = Teams::new(&secs);
        let g2 = teams2.start("tm", SIDE_PLAYER);
        let mut battle2 = campaign_battle(vec![unit(10, SIDE_PLAYER, KIND_TANK, 0, 0)]);
        assert!(battle2.configure_lift(10, 1, 1, 1));
        teams2.attach(g2, 10);
        let mut locals2 = HashMap::new();
        teams2.tick(&mut battle2, &mut locals2);
        assert!(matches!(
            teams2.groups.get(&g2).map(|g| g.phase),
            Some(Phase::WaitingFull)
        ));
        // Kill the only member → prune ends the group.
        battle2.scenario_destroy(&[10]);
        teams2.tick(&mut battle2, &mut locals2);
        assert!(
            !teams2.groups.contains_key(&g2),
            "member disappearance must end WaitingFull, not spin"
        );
        assert!(locals2.get(&3).is_none());
    }

    #[test]
    fn truck_load_unload_eligible_only_and_advances() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "45,0"), ("1", "44,0"), ("2", "39,9")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            unit(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        ]);
        teams.mark_truck_eligible(&[1]);
        teams.attach(group, 1);
        teams.attach(group, 2);
        teams.attach(group, 3);
        let mut locals = HashMap::new();
        // First tick: TruckLoad then TruckUnload then SetLocal — all immediate.
        teams.tick(&mut battle, &mut locals);
        assert!(
            !teams.truck_is_loaded(1),
            "load then unload on the same tick leaves imagery cleared"
        );
        assert!(!teams.truck_is_loaded(2), "non-eligible tank must not flip");
        assert_eq!(locals.get(&9), Some(&true), "truck opcodes must advance");

        // Isolated load without a following unload.
        let secs2 = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "45,0"), ("1", "39,4")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams2 = Teams::new(&secs2);
        let g2 = teams2.start("tm", SIDE_PLAYER);
        let mut battle2 = campaign_battle(vec![unit(7, SIDE_PLAYER, KIND_TANK, 0, 0)]);
        teams2.mark_truck_eligible(&[7]);
        teams2.attach(g2, 7);
        let mut locals2 = HashMap::new();
        teams2.tick(&mut battle2, &mut locals2);
        assert!(teams2.truck_is_loaded(7));
        assert_eq!(locals2.get(&4), Some(&true));
    }

    #[test]
    fn scout_moves_to_enemy_building_or_skips_when_missing() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "48,0"), ("1", "39,6")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 6, 2),
            unit(21, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
        ]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        assert!(
            matches!(
                teams.groups.get(&group).map(|g| &g.phase),
                Some(Phase::Moving { x: 6, y: 2, .. })
            ),
            "Scout must move toward the nearest enemy building"
        );

        let mut teams2 = Teams::new(&secs);
        let g2 = teams2.start("tm", SIDE_PLAYER);
        let mut battle2 = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        teams2.attach(g2, 1);
        let mut locals2 = HashMap::new();
        teams2.tick(&mut battle2, &mut locals2);
        assert_eq!(
            locals2.get(&6),
            Some(&true),
            "Scout with no enemy building advances without inventing a target"
        );
    }

    #[test]
    fn begin_production_registers_house_and_advances() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "29,0"), ("1", "39,1")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        let empty = HashMap::new();
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner = HashMap::new();
        owner.insert(1, 3usize);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut fx = ScriptFx {
            owner_by_unit: &mut owner,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: 0,
            house_by_id: &empty_by_id,
            house_pop_index: &empty_pop,
            player_keys: &empty_keys,
            ally_keys: &empty_keys,
            deploy: None,
            support: None,
        };
        teams.tick_with_targets(&mut battle, &mut locals, &empty, &mut fx);
        assert!(teams.production_houses().contains(&3));
        assert_eq!(locals.get(&1), Some(&true));
    }

    #[test]
    fn iron_curtain_fires_when_gate_ready_and_pulses() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "55,0"), ("1", "39,2")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_iron_frames(30);
        teams.set_iron_gate(
            1,
            super::powers::SuperGate {
                present: true,
                ready: true,
                nearly: false,
            },
        );
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        let empty = HashMap::new();
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner = HashMap::new();
        owner.insert(1, 1usize);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut fx = ScriptFx {
            owner_by_unit: &mut owner,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: 0,
            house_by_id: &empty_by_id,
            house_pop_index: &empty_pop,
            player_keys: &empty_keys,
            ally_keys: &empty_keys,
            deploy: None,
            support: None,
        };
        teams.tick_with_targets(&mut battle, &mut locals, &empty, &mut fx);
        assert!(teams.iron_protected(1, 0));
        assert_eq!(
            locals.get(&2),
            Some(&true),
            "iron curtain advances after fire"
        );
        // Missing gate skips.
        let mut teams2 = Teams::new(&secs);
        let g2 = teams2.start("tm", SIDE_PLAYER);
        let mut battle2 = campaign_battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        teams2.attach(g2, 1);
        let mut locals2 = HashMap::new();
        teams2.tick(&mut battle2, &mut locals2);
        assert_eq!(locals2.get(&2), Some(&true), "missing iron gate skips");
    }

    #[test]
    fn chrono_attack_without_support_refuses_teleport_substitute() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "57,4"), ("1", "39,3")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.set_chrono_gate(
            0,
            super::powers::SuperGate {
                present: true,
                ready: true,
                nearly: false,
            },
        );
        let group = teams.start("tm", SIDE_PLAYER);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(9, SIDE_ENEMY, KIND_INFANTRY, 20, 20),
        ]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        let empty = HashMap::new();
        let empty_by_id = HashMap::new();
        let empty_pop = HashMap::new();
        let empty_keys = HashSet::new();
        let mut owner = HashMap::new();
        owner.insert(1, 0usize);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut fx = ScriptFx {
            owner_by_unit: &mut owner,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: 0,
            house_by_id: &empty_by_id,
            house_pop_index: &empty_pop,
            player_keys: &empty_keys,
            ally_keys: &empty_keys,
            deploy: None,
            support: None,
        };
        teams.tick_with_targets(&mut battle, &mut locals, &empty, &mut fx);
        assert_eq!(
            locals.get(&3),
            Some(&true),
            "without Support chrono must advance without inventing a teleport"
        );
        let u = battle.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((u.x, u.y), (0, 0), "must not single-teleport members");
        let _ = group;
    }

    #[test]
    fn undistributed_idle_shroud_speech_sound_firesale_anim() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            (
                "sc",
                &[
                    ("0", "13,0"),
                    ("1", "22,0"),
                    ("2", "24,3"),
                    ("3", "25,4"),
                    ("4", "30,0"),
                    ("5", "51,7"),
                    ("6", "39,9"),
                ],
            ),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2)]);
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        let empty = HashMap::new();
        let empty_by_id: HashMap<i64, String> = HashMap::new();
        let mut empty_pop = HashMap::new();
        empty_pop.insert("Soviets".to_string(), 1usize);
        let empty_keys = HashSet::new();
        let mut owner = HashMap::new();
        owner.insert(1, 1usize);
        let mut flashes = super::super::flashes::Flashes::new();
        let mut cues = Vec::new();
        let mut cue_seq = 0u32;
        let mut fx = ScriptFx {
            owner_by_unit: &mut owner,
            flashes: &mut flashes,
            cues: &mut cues,
            cue_seq: &mut cue_seq,
            tick: 0,
            house_by_id: &empty_by_id,
            house_pop_index: &empty_pop,
            player_keys: &empty_keys,
            ally_keys: &empty_keys,
            deploy: None,
            support: None,
        };
        // Idle + speech/sound/firesale/anim may advance same tick; shroud starts Moving.
        teams.tick_with_targets(&mut battle, &mut locals, &empty, &mut fx);
        // Force idle so shroud wait completes on later ticks.
        for _ in 0..8 {
            if locals.contains_key(&9) {
                break;
            }
            let _ = battle.script_stop(SIDE_ENEMY, &[1]);
            fx.tick = battle.tick_count();
            teams.tick_with_targets(&mut battle, &mut locals, &empty, &mut fx);
            battle.tick();
        }
        assert!(
            cues.iter().any(|c| c.kind == 19 && c.value == "3"),
            "PlaySpeech must emit indexed speech cue"
        );
        assert!(
            cues.iter().any(|c| c.kind == 99 && c.value == "4"),
            "PlaySound must emit indexed sound cue"
        );
        assert!(
            cues.iter().any(|c| c.kind == 41 && c.value == "7"),
            "PlayAnimation must emit indexed anim cue"
        );
        assert_eq!(teams.take_fire_sales(), vec!["Soviets".to_string()]);
        assert_eq!(
            locals.get(&9),
            Some(&true),
            "script 13/22/24/25/30/51 must complete"
        );
    }

    #[test]
    fn enter_grinder_via_script_line_consumes_adjacent() {
        let secs = sections(&[
            ("ScriptTypes", &[("0", "sc")]),
            ("sc", &[("0", "60,0")]),
            ("TeamTypes", &[("0", "tm")]),
            ("tm", &[("Script", "sc")]),
        ]);
        let mut teams = Teams::new(&secs);
        teams.mark_facility(
            10,
            super::orders::FacilityMark {
                grinding: true,
                ..super::orders::FacilityMark::default()
            },
        );
        let group = teams.start("tm", SIDE_ENEMY);
        let mut battle = campaign_battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            unit(10, SIDE_ENEMY, KIND_BASE, 2, 0),
        ]);
        assert!(battle.reserve_structure(10, 1, 1));
        teams.attach(group, 1);
        let mut locals = HashMap::new();
        teams.tick(&mut battle, &mut locals);
        teams.tick_facility_seeks(&mut battle);
        assert!(
            !battle.units().iter().any(|u| u.id == 1 && u.hp > 0)
                || teams.facility_seeks.iter().any(|s| s.unit == 1),
            "grinder must consume adjacent infantry or retain a seek"
        );
    }
}
