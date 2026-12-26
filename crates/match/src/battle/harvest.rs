//! Ore harvest / return-to-refinery state machine (GatherOre + ReturnOre).
//!
//! Player miners use `Battle::move_to` + `Battle::grant`. Computer miners (via
//! `tick_opponents`, with `tick_enemy` as legacy adapter) use
//! `Battle::ai_move_for` + `set_worker`, share one ore map / depleted set, dock
//! at same-side refineries, and accumulate unload income by raw side.
//!
//! Return mode is rules-driven: `Teleporter` + `ChronoHarvTooFarDistance` for
//! chrono recall (forced DockOrder pads skip the distance ceiling), else ground
//! move; `HarvesterTooFarDistance` and a single per-pad dock hold gate congestion
//! / queueing (explicit docks skip the too-far queue). Docking faces engine 270°
//! (east) before unload. Successful unload defers hold release until every miner
//! in that economy pass has run (peer still queues), then resumes gather preferring
//! `last_ore`.
//!
//! Submodules: [`ore`] growth + multi-resource field + incremental refresh,
//! [`dock`] pad queue / forced player docks / facing, [`slaves`] Enslaves crew
//! cycle and FreeSlaves on master loss.

mod dock;
mod minerals;
mod ore;
mod player;
mod roster;
mod slaves;
mod smoke;

use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{SIDE_ENEMY, SIDE_PLAYER};
use rera21_sim::map::terrain::CellLevel;

use crate::rules::MinerProfile;

use self::dock::{
    DockBook, chebyshev, docking_tile, docking_tile_blocked, find_queue_cell, near_refinery,
    needs_dock_facing, request_dock_facing,
};
#[cfg(test)]
use self::dock::{find_refinery, is_refinery, refinery_still_valid};
use self::ore::{OreField, ResourceKind};
use self::roster::Roster;
use self::slaves::SlaveYard;
#[cfg(test)]
use self::slaves::is_slave_master_type;

use super::{Battle, Rules, UnitMeta};

/// Re-issue move orders at most this often (matches classic 15-tick harvest pacing).
const MOVE_PERIOD: u32 = 15;
/// A cutter completes nine stages. Mission dispatch observes the stage
/// before the animation advances, so the completed cut is seen one tick later.
fn cut_period(rate: u32) -> u32 {
    9u32.saturating_mul(rate).saturating_add(1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WorkClock {
    #[default]
    Ready,
    /// A map Guard is visited in the placement order of all mobile units.
    PlacedGuard,
    PlayerMove(u32),
    Search(u32),
    Cutting(u32),
    LeavingPatch(u32),
    /// Driving to a waiting cell without a berth reservation.
    SeekingBerth(u32),
    Returning(u32),
    FinishingDrive,
    /// A live Enter turn. The locomotor may invalidate the scheduled
    /// revisit while an already committed stride still owns this turn.
    EnterVisit {
        started: u32,
        due: u32,
        finishing: bool,
    },
    Entering(u32),
    StartUnload(u32),
    Dumping(u32),
    Restart(u32),
}

/// Throttle full ore / refinery rescans while a miner is waiting.
const SCAN_PERIOD: u32 = 30;
/// Default harvester `Storage` when rules do not expose a capacity field.
const DEFAULT_CAPACITY: u32 = 28;
/// Ore units collected per harvest tick while standing on a stocked cell.
const GATHER_RATE: u32 = 1;
/// No position progress for this many ticks → drop target and rescan.
const STUCK_TICKS: u32 = 90;
/// Transition through guard and search after the manual route comes to rest.
const SEARCH_AFTER_ARRIVAL: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    MovingToOre,
    /// The last stride has finished. Keep the claim and mission deadline
    /// without exposing a navigation destination or starting the cutter.
    AtOre,
    /// A competing unit took the patch. Re-scan from the reached cell on
    /// the next Harvest visit, after the drive has given up its destination.
    RescanOre,
    /// A vehicle already held the destination when the command arrived.
    /// This is a Move visit until the real goal opens or the drive settles.
    MoveToClaim,
    Harvesting,
    MovingToRefinery,
    /// On the docking tile: face engine 270° (east) before unload.
    Docking,
    Unloading,
    /// A placed or explicitly stopped guard, released by a new order.
    Stationed,
    /// The destination is gone, but a committed stride must finish.
    Stopping,
    Interrupted,
}

#[derive(Clone, Debug)]
struct Miner {
    side: u8,
    phase: Phase,
    phase_tick: u32,
    /// Accumulated credit value (profiled) or legacy unit cargo.
    cargo: u32,
    capacity: u32,
    /// Resolved once at miner creation; `None` keeps legacy gather/full rules.
    profile: Option<MinerProfile>,
    walk_rate: u32,
    idle_rate: u32,
    /// Last stationary animation sample, independent of the next cargo visit.
    shovel_time: Option<u32>,
    /// Portion count toward `profile.storage` (ignored without profile).
    loads: u32,
    /// Ore-class portion count (Riparius); settled before gems.
    ore_loads: u32,
    /// Gem-class portion count (Cruentus).
    gem_loads: u32,
    /// Exact portion values at pickup, independent of the current rules price.
    gem_credits: u32,
    target_ore: Option<(i32, i32)>,
    target_ref: Option<(i32, i32)>,
    /// Ore cell that recently failed (stuck); skipped until no alternative remains.
    skip_ore: Option<(i32, i32)>,
    last_move_tick: Option<u32>,
    last_scan_tick: Option<u32>,
    /// Last profiled gather tick (15-tick pacing); cleared on unload.
    last_gather_tick: Option<u32>,
    clock: WorkClock,
    /// The mission visit observes the drive before this step pays its last
    /// stride. Save that fact only for a visit due on the current step.
    driving_at_visit: bool,
    last_progress_tick: u32,
    last_x: i32,
    last_y: i32,
    interrupt_tick: u32,
    /// A change of owner or an exhausted patch can send a partial load home.
    /// A player command or completed delivery clears this preference.
    prefer_return: bool,
    /// Last standable ore cell this miner harvested; preferred after unload.
    last_ore: Option<(i32, i32)>,
    /// Player GatherOrder / GatherAt: keep map wait gate and pinned ore cell.
    explicit_gather: bool,
}

/// Bundles per-tick miner identity so phase helpers stay under clippy's arg limit.
#[derive(Clone, Copy)]
struct MinerStep {
    id: u32,
    tick: u32,
    pos: (i32, i32),
    side: u8,
}

impl Miner {
    fn new(x: i32, y: i32, tick: u32, side: u8, profile: Option<MinerProfile>) -> Self {
        Self {
            side,
            phase: Phase::Idle,
            phase_tick: tick,
            cargo: 0,
            capacity: DEFAULT_CAPACITY,
            profile,
            walk_rate: 1,
            idle_rate: 0,
            shovel_time: None,
            loads: 0,
            ore_loads: 0,
            gem_loads: 0,
            gem_credits: 0,
            target_ore: None,
            target_ref: None,
            skip_ore: None,
            last_move_tick: None,
            last_scan_tick: None,
            last_gather_tick: None,
            clock: WorkClock::Ready,
            driving_at_visit: false,
            last_progress_tick: tick,
            last_x: x,
            last_y: y,
            interrupt_tick: 0,
            prefer_return: false,
            last_ore: None,
            explicit_gather: false,
        }
    }

    fn is_full(&self) -> bool {
        match self.profile {
            Some(p) => self.loads >= p.storage,
            None => self.cargo >= self.capacity,
        }
    }

    /// Start Enter before its movement/berth checks. A turn may be opened
    /// before house decisions or by a new mission in the economy pass.
    fn visit_enter(&mut self, b: &mut Battle, tick: u32, rate: u32) {
        if matches!(self.clock, WorkClock::EnterVisit { started, .. } if started == tick)
            || matches!(self.clock, WorkClock::Entering(due) if tick < due)
        {
            return;
        }
        self.clock = WorkClock::EnterVisit {
            started: tick,
            due: tick.saturating_add(b.next_mission_interval(rate)),
            finishing: self.clock == WorkClock::FinishingDrive,
        };
    }

    /// Finish a cut before handing off to Enter. Both a full hold and an
    /// exhausted patch with a partial load leave on the same mission cadence.
    fn finish_cut(&mut self, tick: u32) {
        if matches!(self.clock, WorkClock::Cutting(_)) {
            self.clock = WorkClock::LeavingPatch(tick.saturating_add(1));
        }
        self.prefer_return = !self.is_empty();
        self.phase = Phase::Idle;
        self.target_ore = None;
        self.last_scan_tick = None;
    }

    fn contact_range(&self, rules: &Rules) -> u32 {
        self.profile
            .filter(|p| p.teleporter)
            .map_or(rules.harvester_too_far, |p| p.max_recall)
    }

    fn visit_return(&mut self, b: &mut Battle, rules: &Rules, tick: u32) {
        if matches!(self.clock, WorkClock::SeekingBerth(due) if tick >= due) {
            let wait = b.next_mission_interval(rules.general.harvest_ticks);
            self.clock = WorkClock::SeekingBerth(tick.saturating_add(wait));
            return;
        }
        if matches!(self.clock, WorkClock::LeavingPatch(due) if tick >= due) {
            // Draw the delay on the next Harvest visit, in mission order.
            let wait = b.next_mission_interval(rules.general.harvest_ticks);
            self.clock = WorkClock::Returning(tick.saturating_add(wait).saturating_add(1));
        }
    }

    fn visit_unload(&mut self, b: &mut Battle, rules: &Rules, tick: u32) {
        match self.clock {
            WorkClock::StartUnload(first) if tick >= first => {
                let rate = b.next_mission_interval(rules.general.unload_ticks);
                let stages = rules.general.harvester_dump_ticks.saturating_add(1);
                self.clock = WorkClock::Dumping(tick.saturating_add(rate.max(stages)));
            }
            WorkClock::Dumping(due) if tick > due && self.is_empty() => {
                let rate = b.next_mission_interval(rules.general.harvest_ticks);
                self.clock = WorkClock::Restart(tick.saturating_add(rate));
            }
            _ => {}
        }
    }

    fn release_job(&mut self, tick: u32) {
        self.interrupt_tick = tick;
        self.last_ore = None;
        self.target_ore = None;
        self.target_ref = None;
        self.skip_ore = None;
        self.last_move_tick = None;
        self.clock = WorkClock::Ready;
        self.driving_at_visit = false;
        self.prefer_return = false;
        self.explicit_gather = false;
    }

    fn resume_due(&self, tick: u32) -> bool {
        match (self.phase, self.clock) {
            (Phase::Interrupted, _) => {
                tick.saturating_sub(self.interrupt_tick) >= SEARCH_AFTER_ARRIVAL
            }
            (Phase::Idle, WorkClock::Restart(due)) => tick >= due,
            _ => false,
        }
    }

    fn may_seek_ore(&self) -> bool {
        self.is_empty() || (self.profile.is_some() && !self.is_full() && !self.prefer_return)
    }

    fn is_empty(&self) -> bool {
        self.cargo == 0 && self.ore_loads == 0 && self.gem_loads == 0
    }

    fn clear_cargo(&mut self) {
        self.cargo = 0;
        self.loads = 0;
        self.ore_loads = 0;
        self.gem_loads = 0;
        self.gem_credits = 0;
    }

    fn add_portion(&mut self, kind: ResourceKind, credits: u32) {
        self.cargo = self.cargo.saturating_add(credits);
        self.loads = self.loads.saturating_add(1);
        match kind {
            ResourceKind::Ore => self.ore_loads = self.ore_loads.saturating_add(1),
            ResourceKind::Gem => {
                self.gem_loads = self.gem_loads.saturating_add(1);
                self.gem_credits = self.gem_credits.saturating_add(credits);
            }
        }
    }

    /// Next resource class to settle (ore before gem); returns (kind, credit).
    fn next_bail(&self) -> Option<(ResourceKind, u32)> {
        if self.ore_loads > 0 {
            return Some((
                ResourceKind::Ore,
                self.cargo.saturating_sub(self.gem_credits),
            ));
        }
        if self.gem_loads > 0 {
            return Some((ResourceKind::Gem, self.gem_credits));
        }
        if self.cargo > 0 {
            // Legacy untyped cargo: settle as one lump.
            return Some((ResourceKind::Ore, self.cargo));
        }
        None
    }

    /// Remove one settled class (or all legacy cargo when loads are zero).
    fn take_bail(&mut self, kind: ResourceKind, credit: u32) {
        match kind {
            ResourceKind::Ore if self.ore_loads > 0 => {
                let n = self.ore_loads;
                self.ore_loads = 0;
                self.loads = self.loads.saturating_sub(n);
                self.cargo = self.cargo.saturating_sub(credit);
            }
            ResourceKind::Gem if self.gem_loads > 0 => {
                let n = self.gem_loads;
                self.gem_loads = 0;
                self.gem_credits = 0;
                self.loads = self.loads.saturating_sub(n);
                self.cargo = self.cargo.saturating_sub(credit);
            }
            _ => {
                self.clear_cargo();
            }
        }
    }
}

/// Per-session ore stockpile and harvester AI.
pub(super) struct Harvest {
    field: OreField,
    mineral_rules: minerals::Settings,
    smoke: smoke::Smoke,
    docks: DockBook,
    slaves: SlaveYard,
    roster: Roster,
    /// Active miner state by unit id (sorted iteration). All sides share this
    /// map; player / computer tick paths each advance only their miners once.
    miners: BTreeMap<u32, Miner>,
    /// The filtered BTreeMap traversal preserves id order for dock priority.
    scratch_ids: Vec<u32>,
    /// Stale dock reservations collected before clearing the corresponding miners.
    scratch_sync: Vec<(u32, i32, i32, u8)>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Pass {
    Player,
    Opponents,
    Both,
}

impl Default for Harvest {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Harvest {
    /// The commanded destination survives a temporary queue cell or approach turn.
    pub(super) fn order_target(&self, id: u32) -> Option<super::OrderTarget> {
        let miner = self.miners.get(&id)?;
        if miner.side != SIDE_PLAYER {
            return None;
        }
        match miner.phase {
            Phase::MovingToOre => {
                let (x, y) = miner.target_ore?;
                Some(super::OrderTarget::Move { x, y })
            }
            Phase::MovingToRefinery | Phase::Docking => {
                let target = self.docks.pad_id(miner.target_ref?, miner.side)?;
                Some(super::OrderTarget::Approach { target })
            }
            _ => None,
        }
    }

    pub(super) fn presentation(&self, id: u32, tick: u32) -> Option<super::MinerView> {
        let m = self.miners.get(&id)?;
        let capacity = m.profile.map_or(m.capacity, |p| p.storage);
        Some(super::MinerView {
            ore: if m.profile.is_some() {
                m.ore_loads
            } else {
                m.cargo
            },
            gems: if m.profile.is_some() { m.gem_loads } else { 0 },
            capacity,
            gathering: (m.phase == Phase::Harvesting).then(|| tick.saturating_sub(m.phase_tick)),
            unloading: m.phase == Phase::Unloading,
        })
    }

    /// Build from start payload `ore: [[x, y, amount], ...]`. Non-positive amounts ignored.
    pub(super) fn new(ore: &[[i32; 3]]) -> Self {
        Self {
            field: OreField::from_start(ore),
            mineral_rules: minerals::Settings::default(),
            smoke: smoke::Smoke::default(),
            docks: DockBook::default(),
            slaves: SlaveYard::default(),
            roster: Roster::default(),
            miners: BTreeMap::new(),
            scratch_ids: Vec::new(),
            scratch_sync: Vec::new(),
        }
    }

    /// Tag gem cells that currently hold stock; others are ignored.
    pub(super) fn with_gems(mut self, cells: &[[i32; 2]]) -> Self {
        self.field = self.field.with_gems(cells);
        self
    }

    /// Campaign actions 85/86 / Basic growth gates.
    pub(super) fn set_growth_flags(&mut self, tiberium: bool, vein: bool) {
        self.field.set_growth_flags(tiberium, vein);
    }

    /// One player harvest AI step. Does not drive computer miners.
    /// Caller advances `Battle::tick` separately.
    pub(super) fn tick(&mut self, b: &mut Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let tick = self.prepare(b, rules, meta, Pass::Player);

        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.miners
                .iter()
                .filter(|(_, m)| m.side == SIDE_PLAYER)
                .map(|(&id, _)| id),
        );
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let _ = self.tick_miner(b, rules, meta, id, tick);
        }
        // Free pads after every player miner has observed holders this pass.
        self.docks.flush_pass_releases();
        let mut income = [0u32; 256];
        self.slaves
            .tick(b, rules, meta, &mut self.field, &mut income, None);
        let _ = income[usize::from(SIDE_PLAYER)];
    }

    pub(super) fn worker_animation(&self, id: u32) -> Option<(bool, u32)> {
        self.slaves.animation(id)
    }

    pub(super) fn flush_crew_morphs(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        factory: &mut super::factory::Factory,
        meta: &mut HashMap<u32, UnitMeta>,
    ) {
        self.slaves.flush_morphs(b, rules, factory, meta);
    }

    /// Full economy tick with slave spawn bridge (UnitMeta + next_id).
    /// Integrator should prefer this over separate `tick` + `tick_opponents` once wired.
    pub(super) fn tick_with_slaves(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        income: &mut [u32; 256],
        vision: Option<&super::VisionState>,
    ) {
        let tick = self.prepare(b, rules, meta, Pass::Both);

        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.miners
                .iter()
                .filter(|(_, m)| m.side == SIDE_PLAYER)
                .map(|(&id, _)| id),
        );
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let _ = self.tick_miner(b, rules, meta, id, tick);
        }
        self.docks.flush_pass_releases();
        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.miners
                .iter()
                .filter(|(_, m)| m.side != SIDE_PLAYER && b.is_combatant(m.side))
                .map(|(&id, _)| id),
        );
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let gained = self.tick_miner(b, rules, meta, id, tick);
            if gained == 0 {
                continue;
            }
            let side = self.miners.get(&id).map(|m| m.side).unwrap_or(SIDE_ENEMY);
            let slot = usize::from(side);
            if slot < income.len() {
                income[slot] = income[slot].saturating_add(gained);
            }
        }
        self.docks.flush_pass_releases();
        self.slaves
            .tick_spawn(b, rules, &mut self.field, income, meta, next_id, vision);
    }

    /// One pass over every computer combatant miner (stable id order).
    /// Shares ore / depleted with the player path; each miner advances once.
    /// Unload credits accumulate into `income[raw_side]`; player ledger untouched.
    pub(super) fn tick_opponents(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        income: &mut [u32; 256],
    ) {
        let tick = self.prepare(b, rules, meta, Pass::Opponents);

        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.miners
                .iter()
                .filter(|(_, m)| m.side != SIDE_PLAYER && b.is_combatant(m.side))
                .map(|(&id, _)| id),
        );
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let gained = self.tick_miner(b, rules, meta, id, tick);
            if gained == 0 {
                continue;
            }
            let side = self.miners.get(&id).map(|m| m.side).unwrap_or(SIDE_ENEMY);
            let slot = usize::from(side);
            if slot < income.len() {
                income[slot] = income[slot].saturating_add(gained);
            }
        }
        self.docks.flush_pass_releases();
        self.slaves
            .tick(b, rules, meta, &mut self.field, income, None);
    }

    /// Legacy / test adapter: drive computer harvest and return side-1 unload only.
    #[cfg(test)]
    pub(super) fn tick_enemy(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> u32 {
        let mut income = [0u32; 256];
        self.tick_opponents(b, rules, meta, &mut income);
        income[usize::from(SIDE_ENEMY)]
    }

    /// A player order temporarily owns these workers.
    pub(super) fn interrupt(&mut self, ids: &[u32], tick: u32) {
        let mut ordered = ids.to_vec();
        ordered.sort_unstable();
        ordered.dedup();
        self.interrupt_ordered(&ordered, tick);
    }

    /// Stop cancels a worker's destination immediately. Harvest switches to
    /// Guard now, while an outstanding Move keeps its clock until arrival.
    pub(super) fn stop(&mut self, b: &mut Battle, ordered: &[u32], guard_ticks: u32) {
        self.slaves.interrupt(ordered);
        for &id in ordered {
            self.docks.release_all_for(id);
            let Some(miner) = self.miners.get_mut(&id) else {
                continue;
            };
            let clock = miner.clock;
            let guarding = matches!(miner.phase, Phase::Stationed | Phase::Stopping);
            let moving = b.worker_in_transit(id);
            miner.release_job(b.tick_count());
            miner.phase = if moving {
                Phase::Stopping
            } else {
                Phase::Stationed
            };
            if moving && matches!(clock, WorkClock::PlayerMove(_)) {
                miner.clock = clock;
            } else if !guarding {
                b.start_worker_guard(id, guard_ticks);
            }
        }
    }

    pub(super) fn interrupt_ordered(&mut self, ordered: &[u32], tick: u32) {
        self.slaves.interrupt(ordered);
        for &id in ordered {
            self.docks.release_all_for(id);
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.release_job(tick);
                miner.phase = Phase::Interrupted;
            }
        }
    }

    /// Check the berth from the physical position before advancing the drive.
    /// The mission visit later in this tick owns the next timer roll.
    fn dispatch_return_route(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
    ) {
        let MinerStep {
            id,
            side,
            pos,
            tick,
        } = step;
        let m = &self.miners[&id];
        let Some(profile) = m.profile else { return };
        let entering = matches!(m.clock, WorkClock::Returning(_));
        if entering && profile.teleporter {
            if m.target_ref.is_some() {
                b.end_worker_approach(id);
            }
            return;
        }
        if entering
            && (m.is_empty() || b.worker_order_active(id) || self.docks.forced_pad(id).is_some())
        {
            return;
        }
        let was_seeking = matches!(m.clock, WorkClock::SeekingBerth(_));
        if was_seeking {
            self.miners.get_mut(&id).unwrap().clock = WorkClock::LeavingPatch(tick);
        }
        let Some(anchor) = self.find_pad(b, rules, meta, pos.0, pos.1, side, id) else {
            return;
        };
        let Some(pad) = self.docks.pad_id(anchor, side) else {
            return;
        };
        if !b.has_refinery_dock(pad)
            || b.is_warped(pad)
            || b.buildup(pad).is_some()
            || super::unit_by_sorted_id(b.units(), pad)
                .is_none_or(|u| u.hp <= 0 || u.side != side || (u.x, u.y) != anchor)
        {
            return;
        }

        // A conventional truck keeps its current navigation until arrival.
        // A teleporter can contact the building during that crossing.
        let driving = was_seeking && b.worker_move_active(id, false);
        let in_range = b.refinery_in_range(id, pad, self.miners[&id].contact_range(rules));
        if !entering && in_range && (profile.teleporter || !driving) {
            return;
        }
        let (w, h) = self
            .docks
            .footprint_at(rules, meta, anchor.0, anchor.1, side, id);
        if entering {
            // A truck starts steering on the first Enter visit. Leave occupied
            // berths and stale destinations to the normal queue/retry logic.
            let tile = docking_tile(anchor.0, anchor.1, w, h);
            if !in_range
                || !self.docks.exact_dock(anchor)
                || tile == pos
                || docking_tile_blocked(b, tile.0, tile.1, id)
                || !self.docks.try_reserve(anchor, id)
            {
                return;
            }
            let m = self.miners.get_mut(&id).unwrap();
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some(anchor);
            m.last_move_tick = None;
            m.last_progress_tick = tick;
            m.last_scan_tick = Some(tick);
            m.clock = WorkClock::Entering(tick);
            self.maybe_move(b, id, tick, tile.0, tile.1);
            return;
        }
        let m = self.miners.get_mut(&id).unwrap();
        m.clock = WorkClock::SeekingBerth(tick);
        m.target_ref = Some(anchor);
        if driving || (!profile.teleporter && b.refinery_in_range(id, pad, 3)) {
            return;
        }
        if let Some((qx, qy)) = find_queue_cell(b, anchor.0, anchor.1, w, h, id, pos.0, pos.1)
            && (qx, qy) != pos
        {
            self.maybe_move(b, id, tick, qx, qy);
        }
    }

    /// A resumed search and a cutter exhausting its patch both issue their
    /// next destination before the drive runs. The cutting deadline advances
    /// with each portion, so the economy pass cannot take that portion twice.
    pub(super) fn dispatch_harvest_routes(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        let tick = b.tick_count().saturating_add(1);
        self.scratch_ids.clear();
        self.scratch_ids
            .extend(self.miners.iter_mut().filter_map(|(&id, m)| {
                if b.in_chrono_transition(id) {
                    return None;
                }
                if m.phase == Phase::Stationed && m.clock == WorkClock::PlacedGuard {
                    if b.prepare_placed_miner_guard(id, |world| {
                        self.docks.owns_mining_dock(world, rules, meta, id, m.side)
                    }) {
                        // Guard queues Harvest. Search starts on its next turn.
                        m.phase = Phase::Idle;
                        m.clock = WorkClock::Restart(tick.saturating_add(1));
                    }
                    return None;
                }
                // Mission timers and movement finish in different passes. A timer
                // expiring on the last stride must observe the incoming drive.
                m.driving_at_visit = match (m.phase, m.clock) {
                    (Phase::MovingToOre, WorkClock::Search(due)) if due <= tick => {
                        b.worker_in_transit(id)
                    }
                    (Phase::MoveToClaim, WorkClock::PlayerMove(due)) if due <= tick => {
                        b.worker_move_active(id, true)
                    }
                    _ => false,
                };
                if (m.phase == Phase::MoveToClaim
                    || (m.phase == Phase::MovingToOre && matches!(m.clock, WorkClock::Cutting(_))))
                    && let Some(cell) = m.target_ore
                {
                    b.prepare_mining_approach(id, cell);
                }
                let cutting = m.phase == Phase::Harvesting
                    && !m.is_full()
                    && matches!(m.clock, WorkClock::Cutting(due) if tick >= due);
                let returning = m.phase == Phase::Idle
                    && !m.may_seek_ore()
                    && matches!(m.clock, WorkClock::LeavingPatch(due) | WorkClock::SeekingBerth(due)
                    | WorkClock::Returning(due) if tick >= due);
                (cutting
                    || returning
                    || m.phase == Phase::RescanOre
                    || (m.resume_due(tick) && m.may_seek_ore()))
                .then_some(id)
            }));
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let Some(unit) = super::unit_by_sorted_id(b.units(), id).copied() else {
                continue;
            };
            let side = unit.side;
            if unit.hp <= 0
                || self.miners.get(&id).is_none_or(|m| m.side != side)
                || (side != SIDE_PLAYER && !b.is_combatant(side))
            {
                continue;
            }
            let step = MinerStep {
                id,
                tick,
                pos: (unit.x, unit.y),
                side,
            };
            if self.miners[&id].phase == Phase::Idle && !self.miners[&id].may_seek_ore() {
                self.dispatch_return_route(b, rules, meta, step);
                continue;
            }
            if b.worker_order_active(id) {
                continue;
            }
            if self.miners[&id].phase == Phase::RescanOre {
                if self.after_empty_cell(b, rules, meta, step, true)
                    && self.miners[&id].phase == Phase::MovingToOre
                {
                    self.drive_to_ore(b, rules, step);
                }
                continue;
            }
            if self.miners[&id].phase == Phase::Harvesting {
                if self.miners[&id].target_ore == Some(step.pos)
                    && self.field.map_prices.contains_key(&step.pos)
                    && self.gather(b, rules, meta, step)
                    && self.miners[&id].phase == Phase::MovingToOre
                {
                    self.drive_to_ore(b, rules, step);
                }
                continue;
            }
            let Some(target) = self.select_patch(b, step, rules.general.mineral.long_scan) else {
                continue;
            };
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.clock = WorkClock::Ready;
                miner.last_scan_tick = Some(tick);
            }
            if target != step.pos {
                self.maybe_move(b, id, tick, target.0, target.1);
            }
        }
    }

    /// Player GatherOrder / OrderEffect::GatherAt: pin ore cell and resume mining.
    pub(super) fn gather_at(&mut self, b: &mut Battle, ids: &[u32], x: i32, y: i32, tick: u32) {
        if !b.power_in_bounds(x, y) {
            return;
        }
        for &id in ids {
            self.docks.release_all_for(id);
            let Some(miner) = self.miners.get_mut(&id) else {
                continue;
            };
            if miner.profile.is_some() && b.another_vehicle_on_ore(id, x, y) {
                miner.release_job(tick);
                miner.phase = Phase::MoveToClaim;
                miner.target_ore = Some((x, y));
                miner.last_progress_tick = tick;
                continue;
            }
            miner.phase = Phase::MovingToOre;
            miner.target_ore = Some((x, y));
            miner.last_ore = None;
            miner.target_ref = None;
            miner.skip_ore = None;
            // The simulation already submitted the designated cell for this
            // order. A second Move here would reset the active drive segment.
            miner.last_move_tick = Some(tick);
            // A new destination during a live cut keeps the Harvest mission
            // active. A stationary guard or ordinary Move starts a new search.
            if !matches!(miner.clock, WorkClock::Cutting(_)) {
                miner.clock = WorkClock::Ready;
            }
            miner.interrupt_tick = tick;
            miner.explicit_gather = true;
            miner.prefer_return = false;
            miner.last_progress_tick = tick;
        }
    }

    /// Player DockOrder on a refinery: force return to that pad.
    pub(super) fn dock_at(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        commands: &[(u32, u32)],
        tick: u32,
    ) {
        if commands.is_empty() {
            return;
        }
        // One live index per command batch, including multi-miner returns.
        self.roster.refresh(b, rules, meta);
        self.docks.rebuild_index(b, &self.roster);
        for &(id, dock_unit) in commands {
            let side = match self.miners.get(&id) {
                Some(m) => m.side,
                None => continue,
            };
            let Some(pad) = super::unit_by_sorted_id(b.units(), dock_unit) else {
                continue;
            };
            let anchor = (pad.x, pad.y);
            if !self.docks.force_pad(b, rules, meta, id, side, anchor) {
                continue;
            }
            self.docks.release_for(id);
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.target_ref = Some(anchor);
                miner.target_ore = None;
                miner.phase = Phase::MovingToRefinery;
                miner.prefer_return = true;
                miner.explicit_gather = false;
                miner.last_move_tick = None;
                // Enter visits a moving worker before the locomotor finishes
                // its committed stride. Recall cannot use that stride's final
                // visit, even though the economy runs after movement.
                miner.clock = if miner
                    .profile
                    .is_some_and(|p| p.teleporter && p.max_recall > 0)
                    && b.worker_in_transit(id)
                {
                    WorkClock::FinishingDrive
                } else {
                    WorkClock::Ready
                };
                miner.last_progress_tick = tick;
                miner.interrupt_tick = tick;
            }
        }
    }

    /// Cells fully drained this session, sorted by (x, y).
    pub(super) fn depleted(&self) -> Vec<[i32; 2]> {
        self.field.depleted_list()
    }

    pub(super) fn replace_map_ore(&mut self, battle: &mut Battle, cells: &[[i32; 4]]) {
        for &(x, y) in self.field.map_prices.keys() {
            battle.set_mineral_present(x, y, false);
        }
        self.field.set_map_ore(cells);
        for &[x, y, _, _] in cells {
            battle.set_mineral_present(x, y, true);
        }
    }

    #[cfg(test)]
    fn set_map_ore(&mut self, cells: &[[i32; 4]]) {
        self.field.set_map_ore(cells);
    }

    /// Incremental map-ore upsert for the session main loop.
    /// Only listed cells change; neighbors keep stock / prices / dirty state.
    pub(super) fn refresh_map_ore(&mut self, battle: &mut Battle, cells: &[[i32; 4]]) {
        self.field.refresh_map_ore(cells);
        for &[x, y, data, _] in cells {
            battle.set_mineral_present(x, y, data >= 0);
        }
    }

    /// Publish map-ore cell changes since the last drain.
    pub(super) fn drain_ore_updates(&mut self, apply: impl FnMut(i32, i32, Option<u8>)) {
        self.field.drain_updates(apply);
    }

    /// Sale / unspawn: release slave crew from a master (FreeSlaves).
    pub(super) fn release_slave_master(&mut self, b: &mut Battle, master_id: u32) {
        self.slaves.release_master(b, master_id);
    }

    /// NotifySell / structure removal: undock pad holders, clear forced returns,
    /// and FreeSlaves for Enslaves masters (DockTrait.onSell + SlaveMinerTrait).
    /// Call while the building id is still in the roster so the anchor resolves.
    pub(super) fn release_sold(&mut self, b: &mut Battle, building_id: u32) {
        let Some(unit) = super::unit_by_sorted_id(b.units(), building_id).copied() else {
            self.release_slave_master(b, building_id);
            return;
        };
        let anchor = (unit.x, unit.y);
        // Drop the single ore-dock hold at this pad (baseline undockUnit).
        if let Some(miner_id) = self.docks.holders.remove(&anchor) {
            self.docks.clear_force(miner_id);
            if let Some(miner) = self.miners.get_mut(&miner_id) {
                if miner.target_ref == Some(anchor) {
                    miner.target_ref = None;
                    if matches!(
                        miner.phase,
                        Phase::MovingToRefinery | Phase::Docking | Phase::Unloading
                    ) {
                        miner.phase = if miner.is_empty() {
                            Phase::Idle
                        } else {
                            Phase::MovingToRefinery
                        };
                    }
                }
            }
        }
        // Clear forced DockOrder pins aimed at this pad.
        self.scratch_ids.clear();
        for (&miner_id, &pad) in self.docks.forced.iter() {
            if pad == anchor {
                self.scratch_ids.push(miner_id);
            }
        }
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            self.docks.clear_force(id);
            if let Some(miner) = self.miners.get_mut(&id) {
                if miner.target_ref == Some(anchor) {
                    miner.target_ref = None;
                }
            }
        }
        // Miners mid-return to this pad: drop the lock so they reacquire next tick.
        self.scratch_ids.clear();
        self.scratch_ids.extend(
            self.miners
                .iter()
                .filter(|(_, m)| m.target_ref == Some(anchor))
                .map(|(&id, _)| id),
        );
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.target_ref = None;
            }
        }
        self.release_slave_master(b, building_id);
    }
}

impl Harvest {
    fn reap_dead(&mut self, b: &Battle) {
        // Sorted roster: binary lookup per miner — reuse scratch, no fresh id Vec.
        let units = b.units();
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.miners.keys().copied());
        self.miners
            .retain(|id, _| matches!(super::unit_by_sorted_id(units, *id), Some(u) if u.hp > 0));
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            if !self.miners.contains_key(&id) {
                self.docks.release_for(id);
            }
        }
    }

    /// Mind-control / release: adopt `Unit.side`, drop ore/refinery targets, keep cargo.
    fn reconcile_sides(&mut self, b: &Battle) {
        // Sorted roster: side by id binary search — reuse scratch for transfers.
        let units = b.units();
        self.scratch_ids.clear();
        for (id, miner) in self.miners.iter_mut() {
            let Some(unit) = super::unit_by_sorted_id(units, *id) else {
                continue;
            };
            if unit.hp <= 0 {
                continue;
            }
            let unit_side = unit.side;
            if miner.side == unit_side {
                continue;
            }
            apply_owner_change(miner, unit_side);
            self.scratch_ids.push(*id);
        }
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            self.docks.release_for(id);
        }
    }

    /// Keep registration and income order independent of roster layout. Master
    /// loss can release units, so take the type snapshot only after that pass.
    fn prepare(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        pass: Pass,
    ) -> u32 {
        let tick = b.tick_count();
        self.reap_dead(b);
        self.reconcile_sides(b);
        if !self.minerals_configured() {
            self.field
                .tick_growth(b, tick, rules.mineral_growth_interval());
        }
        self.slaves.reap(b, tick);
        self.roster.refresh(b, rules, meta);
        self.slaves.sync(b, rules, &self.roster);
        if pass != Pass::Opponents {
            self.register_miners(b, rules, meta, tick, |_, side| side == SIDE_PLAYER);
        }
        if pass != Pass::Player {
            self.register_miners(b, rules, meta, tick, |_, side| side != SIDE_PLAYER);
        }
        self.docks.rebuild_index(b, &self.roster);
        self.docks
            .reap_forced(b, rules, meta, |id| self.miners.get(&id).map(|m| m.side));
        self.reap_stale_dock_holders(b, rules, meta);
        tick
    }

    fn register_miners(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        tick: u32,
        include: impl Fn(u32, u8) -> bool,
    ) {
        for &(slot, role) in &self.roster.rows {
            if !role.miner {
                continue;
            }
            let unit = b.units()[slot];
            if !include(unit.id, unit.side) || !b.is_combatant(unit.side) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = self.miners.entry(unit.id) {
                let definition = meta
                    .get(&unit.id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|type_id| rules.miner_definition(type_id));
                let mut miner = Miner::new(
                    unit.x,
                    unit.y,
                    tick,
                    unit.side,
                    definition.map(|d| d.profile),
                );
                if let Some(d) = definition {
                    miner.walk_rate = d.walk_rate;
                    miner.idle_rate = d.idle_rate;
                }
                entry.insert(miner);
                // Armed ore trucks must not take skirmish map-wide auto-attack.
                b.set_worker(unit.id, true);
            }
        }
    }

    /// Accept player commands immediately. Placed opposing sentries must
    /// also be known before the first object pass, even with no Harvest order.
    pub(super) fn bind_player_miners(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        guarding: &[u32],
    ) {
        self.roster.refresh(b, rules, meta);
        let mut sorted;
        let guarding = if guarding.is_sorted() {
            guarding
        } else {
            sorted = guarding.to_vec();
            sorted.sort_unstable();
            &sorted
        };
        self.register_miners(b, rules, meta, b.tick_count(), |id, side| {
            side == SIDE_PLAYER || guarding.binary_search(&id).is_ok()
        });
        for id in guarding {
            if let Some(miner) = self.miners.get_mut(id) {
                miner.phase = Phase::Stationed;
                miner.clock = WorkClock::PlacedGuard;
            }
        }
        if !guarding.is_empty() {
            self.docks.rebuild_index(b, &self.roster);
        }
    }

    /// A placed Harvest order must be ready for the first movement pass.
    /// Only registered workers can act on the order. New player commands
    /// replace this deadline in the same way as a post-unload restart.
    pub(super) fn start_harvesting(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        orders: &[u32],
    ) {
        let tick = b.tick_count();
        self.register_miners(b, rules, meta, tick, |_, side| side != SIDE_PLAYER);
        for id in orders {
            if let Some(miner) = self.miners.get_mut(id)
                && miner.phase == Phase::Idle
            {
                miner.clock = WorkClock::Restart(tick.saturating_add(1));
            }
        }
    }

    /// Visit existing missions in unit order, before the houses. The cached
    /// dock index is rebuilt later by prepare(), so verify its live identity
    /// and readiness here. A drive may already have claimed its berth.
    /// Payment remains in the economy pass.
    pub(super) fn visit_missions(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        let tick = b.tick_count();
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.miners.keys().copied());
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let Some(unit) = super::unit_by_sorted_id(b.units(), id).copied() else {
                continue;
            };
            let Some(miner) = self.miners.get_mut(&id) else {
                continue;
            };
            let side = unit.side;
            if unit.hp <= 0 || side != miner.side || (side != SIDE_PLAYER && !b.is_combatant(side))
            {
                continue;
            }
            if b.in_chrono_transition(id) {
                miner.shovel_time = None;
                continue;
            }
            // Even a stationary miner can animate between two mission visits.
            miner.shovel_time = b.advance_worker_animation(id, miner.walk_rate, miner.idle_rate);
            if miner.phase == Phase::Idle {
                miner.visit_return(b, rules, tick);
                if !matches!(miner.clock, WorkClock::Returning(due) if tick >= due)
                    || miner.may_seek_ore()
                    || !miner
                        .profile
                        .is_some_and(|p| p.teleporter && p.max_recall > 0)
                    || self.docks.forced_pad(id).is_some()
                {
                    continue;
                }
            }
            if miner.phase == Phase::Harvesting {
                continue;
            }
            let step = MinerStep {
                id,
                tick,
                pos: (unit.x, unit.y),
                side,
            };
            if miner.phase == Phase::MoveToClaim {
                let moving = matches!(miner.clock, WorkClock::PlayerMove(_));
                if miner.driving_at_visit || b.worker_move_active(id, moving) {
                    if !matches!(miner.clock, WorkClock::PlayerMove(due) if tick < due) {
                        let period = b.next_mission_interval(rules.general.move_ticks);
                        miner.clock = WorkClock::PlayerMove(tick.saturating_add(period));
                    }
                } else if miner.target_ore == Some(step.pos) {
                    // An actual arrival follows the ordinary player drive
                    // handoff. A stop short of it must not start a new search.
                    miner.release_job(tick);
                    miner.phase = Phase::Interrupted;
                } else if !matches!(miner.clock, WorkClock::PlayerMove(due) if tick < due) {
                    miner.release_job(tick);
                    miner.phase = Phase::Stationed;
                    b.start_worker_guard(id, rules.general.guard_ground_ticks);
                }
                continue;
            }
            if miner.phase == Phase::Interrupted
                || (miner.phase == Phase::Stopping
                    && matches!(miner.clock, WorkClock::PlayerMove(_)))
            {
                // A player drive replaces Harvest, but keeps visiting Move
                // while the route is owned by the player. The same order
                // cannot be visited again in the economy pass.
                let moving = matches!(miner.clock, WorkClock::PlayerMove(_));
                if !b.worker_move_active(id, moving) {
                    miner.clock = WorkClock::Ready;
                    if miner.phase == Phase::Stopping {
                        miner.phase = Phase::Stationed;
                        b.start_worker_guard(id, rules.general.guard_ground_ticks);
                    }
                } else if !matches!(miner.clock, WorkClock::PlayerMove(due) if tick < due) {
                    let period = b.next_mission_interval(rules.general.move_ticks);
                    miner.clock = WorkClock::PlayerMove(tick.saturating_add(period));
                }
                continue;
            }
            if matches!(miner.phase, Phase::Stationed | Phase::Stopping) {
                if miner.clock != WorkClock::PlacedGuard {
                    b.visit_worker_guard(step.id);
                }
                if miner.phase == Phase::Stopping && !b.worker_in_transit(id) {
                    // The cell entered by this stride can start Harvest. Stop
                    // does not grant a search of neighbouring cells.
                    if self.field.stock(step.pos) > 0 && !miner.is_full() {
                        miner.phase = Phase::Idle;
                        miner.clock = WorkClock::Restart(tick.saturating_add(1));
                        miner.last_scan_tick = None;
                    } else {
                        miner.phase = Phase::Stationed;
                    }
                }
                continue;
            }
            if matches!(miner.phase, Phase::MovingToOre | Phase::AtOre) {
                self.visit_harvest(b, rules, step);
                continue;
            }
            let anchor = if miner.phase == Phase::Idle {
                self.docks
                    .find_pad(rules, meta, unit.x, unit.y, side, id, None)
            } else {
                miner.target_ref
            };
            let Some(anchor) = anchor else { continue };
            let Some(pad) = self.docks.pad_id(anchor, side) else {
                continue;
            };
            if !b.has_refinery_dock(pad)
                || b.is_warped(pad)
                || b.buildup(pad).is_some()
                || super::unit_by_sorted_id(b.units(), pad)
                    .is_none_or(|u| u.hp <= 0 || u.side != side || (u.x, u.y) != anchor)
                || !self
                    .docks
                    .pad_still_valid(b, rules, meta, anchor.0, anchor.1, side, id)
            {
                continue;
            }
            let (w, h) = self
                .docks
                .footprint_at(rules, meta, anchor.0, anchor.1, side, id);
            let tile = docking_tile(anchor.0, anchor.1, w, h);
            let free = !self.docks.held_by_other(anchor, id);
            match miner.phase {
                Phase::Idle => {
                    // The first Enter visit belongs to the returning worker,
                    // before house decisions. Claim only a usable berth so two
                    // workers cannot both start Enter for the same destination.
                    let distance = chebyshev(unit.x, unit.y, tile.0, tile.1);
                    if !free
                        || !self.docks.exact_dock(anchor)
                        || distance <= 1
                        || !b.refinery_in_range(id, pad, miner.contact_range(rules))
                        || docking_tile_blocked(b, tile.0, tile.1, id)
                        || !self.docks.try_reserve(anchor, id)
                    {
                        continue;
                    }
                    if miner.target_ref.is_some() && b.worker_in_transit(id) {
                        miner.clock = WorkClock::FinishingDrive;
                    }
                    miner.target_ref = Some(anchor);
                    miner.phase = Phase::MovingToRefinery;
                    miner.last_move_tick = None;
                    miner.last_scan_tick = Some(tick);
                    miner.last_progress_tick = tick;
                    miner.visit_enter(b, tick, rules.general.enter_ticks);
                }
                Phase::MovingToRefinery
                    if matches!(miner.clock, WorkClock::Entering(due) if tick >= due)
                        && miner.profile.is_some_and(|p| !p.teleporter)
                        && self.docks.holders.get(&anchor) == Some(&id) =>
                {
                    // Keep visiting Enter during the approach. If the truck
                    // has arrived, Docking can use this visit without a reroll.
                    miner.visit_enter(b, tick, rules.general.enter_ticks);
                    if (step.pos != tile || b.worker_in_transit(id))
                        && let WorkClock::EnterVisit { due, .. } = miner.clock
                    {
                        miner.clock = WorkClock::Entering(due);
                    }
                }
                Phase::MovingToRefinery
                    if (self.docks.forced_pad(id) == Some(anchor)
                        || miner.clock == WorkClock::FinishingDrive)
                        && miner
                            .profile
                            .is_some_and(|p| p.teleporter && p.max_recall > 0)
                        && (miner.clock == WorkClock::FinishingDrive
                            || (miner.clock == WorkClock::Ready
                                && free
                                && chebyshev(step.pos.0, step.pos.1, tile.0, tile.1) > 1
                                && !docking_tile_blocked(b, tile.0, tile.1, id))) =>
                {
                    miner.visit_enter(b, tick, rules.general.enter_ticks);
                }
                Phase::Docking if free && step.pos == tile => {
                    miner.visit_enter(b, tick, rules.general.enter_ticks);
                }
                Phase::Unloading if free && step.pos == tile => {
                    miner.visit_unload(b, rules, tick);
                    // The refinery opens its vents at every completed dump
                    // stage, including the final empty check.
                    if matches!(miner.clock, WorkClock::Dumping(due) if tick == due)
                        && let Some(name) = meta.get(&pad).and_then(|u| u.type_id.as_deref())
                    {
                        self.smoke.open(pad, anchor, name);
                    }
                }
                _ => {}
            }
        }
        self.smoke.step(b);
    }

    /// Advances one miner. Returns computer unload credits this call (0 for player).
    fn tick_miner(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
        tick: u32,
    ) -> u32 {
        let Some(unit) = super::unit_by_sorted_id(b.units(), id).copied() else {
            return 0;
        };
        if unit.hp <= 0 || b.in_chrono_transition(id) {
            return 0;
        }
        // Ownership may change between economy frames; keep cargo, drop dock/ore.
        if let Some(miner) = self.miners.get_mut(&id) {
            if miner.side != unit.side {
                apply_owner_change(miner, unit.side);
            }
        }
        let side = match self.miners.get(&id) {
            Some(m) => m.side,
            None => return 0,
        };

        // A long route or an ongoing attack owns the worker until it ends.
        {
            let Some(miner) = self.miners.get_mut(&id) else {
                return 0;
            };
            if miner.phase == Phase::Interrupted {
                if b.worker_order_active(id) {
                    miner.interrupt_tick = tick.saturating_add(1);
                    return 0;
                }
                if !miner.resume_due(tick) {
                    return 0;
                }
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
            }
            if unit.x != miner.last_x || unit.y != miner.last_y {
                miner.last_progress_tick = tick;
                miner.last_x = unit.x;
                miner.last_y = unit.y;
            }
        }

        // Phase transitions may need ore/refinery lookups that borrow `self`.
        // Re-read roster position each pass so a same-tick move lands before Docking.
        for _ in 0..8 {
            let phase = match self.miners.get(&id) {
                Some(m) => m.phase,
                None => return 0,
            };
            let pos = super::unit_by_sorted_id(b.units(), id)
                .map(|u| (u.x, u.y))
                .unwrap_or((unit.x, unit.y));
            let step = MinerStep {
                id,
                tick,
                pos,
                side,
            };
            let cont = match phase {
                Phase::Stationed | Phase::Stopping | Phase::Interrupted | Phase::MoveToClaim => {
                    return 0;
                }
                Phase::Idle => self.decide_idle(b, rules, meta, step),
                Phase::MovingToOre | Phase::AtOre => self.drive_to_ore(b, rules, step),
                Phase::RescanOre if tick > self.miners[&id].phase_tick => {
                    self.after_empty_cell(b, rules, meta, step, true)
                }
                Phase::RescanOre => return 0,
                Phase::Harvesting => self.gather(b, rules, meta, step),
                Phase::MovingToRefinery => self.drive_to_refinery(b, rules, meta, step),
                Phase::Docking => self.drive_docking(b, rules, meta, step),
                Phase::Unloading => return self.unload(b, rules, meta, id, step.pos),
            };
            if !cont {
                return 0;
            }
        }
        0
    }

    /// Returns true when the caller should re-enter the phase loop immediately.
    fn decide_idle(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
    ) -> bool {
        if let Some(miner) = self.miners.get_mut(&step.id) {
            miner.visit_return(b, rules, step.tick);
            match miner.clock {
                WorkClock::LeavingPatch(_) | WorkClock::SeekingBerth(_) => return false,
                WorkClock::Restart(due) | WorkClock::Returning(due) if step.tick < due => {
                    return false;
                }
                _ => miner.clock = WorkClock::Ready,
            }
        }
        let (throttle, has_cargo, seek_ore) = {
            let Some(miner) = self.miners.get(&step.id) else {
                return false;
            };
            let throttle = miner.last_scan_tick.is_some_and(|last| {
                step.tick.saturating_sub(last) < SCAN_PERIOD && miner.target_ore.is_none()
            });
            (throttle, !miner.is_empty(), miner.may_seek_ore())
        };
        if throttle {
            return false;
        }
        if let Some(miner) = self.miners.get_mut(&step.id) {
            miner.last_scan_tick = Some(step.tick);
        }

        // Profiled + not full: prefer another ore cell before docking — unless a
        // post-capture delivery must go to the new owner's ready dock first.
        if seek_ore
            && self
                .select_patch(b, step, rules.general.mineral.long_scan)
                .is_some()
        {
            return true;
        }

        if has_cargo {
            if let Some((rx, ry)) =
                self.find_pad(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id)
            {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.target_ref = Some((rx, ry));
                    miner.phase = Phase::MovingToRefinery;
                    miner.last_move_tick = None;
                    miner.last_progress_tick = step.tick;
                }
                return true;
            }
            // No ready same-owner dock: keep cargo and wait (never credit prior owner).
            return false;
        }

        // Releasing the reservation still leaves the empty truck on the
        // unloading cell when there is no ore left to seek. Yield only to a
        // loaded peer returning to this dock, without interrupting orders.
        if b.skirmish_configured()
            && !b.worker_order_active(step.id)
            && let Some((rx, ry)) = self.docks.find_pad(
                rules, meta, step.pos.0, step.pos.1, step.side, step.id, None,
            )
            && self.docks.exact_dock((rx, ry))
        {
            let (w, h) = self
                .docks
                .footprint_at(rules, meta, rx, ry, step.side, step.id);
            if step.pos == docking_tile(rx, ry, w, h)
                && self.miners.values().any(|other| {
                    other.side == step.side
                        && !other.is_empty()
                        && other.target_ref == Some((rx, ry))
                })
                && let Some((x, y)) =
                    find_queue_cell(b, rx, ry, w, h, step.id, step.pos.0, step.pos.1)
            {
                self.maybe_move(b, step.id, step.tick, x, y);
            }
        }
        false
    }

    fn select_patch(&mut self, b: &mut Battle, step: MinerStep, radius: u16) -> Option<(i32, i32)> {
        let target = self.claim_ore(b, step, radius)?;
        let miner = self.miners.get_mut(&step.id)?;
        miner.target_ore = Some(target);
        miner.phase = Phase::MovingToOre;
        miner.last_move_tick = None;
        miner.last_progress_tick = step.tick;
        Some(target)
    }

    /// Only the search phase arms a mission deadline. The field pass can
    /// enter it after a new order, or observe a deadline already set by the
    /// current mission visit. Both paths share one clock.
    fn visit_harvest(&mut self, b: &mut Battle, rules: &Rules, step: MinerStep) {
        let Some(miner) = self.miners.get_mut(&step.id) else {
            return;
        };
        let Some(cell) = miner.target_ore else { return };
        if miner.profile.is_none()
            || !self.field.map_prices.contains_key(&cell)
            || matches!(miner.clock, WorkClock::Cutting(_))
            || matches!(miner.clock, WorkClock::Search(due) if step.tick < due)
            || (cell == step.pos && !miner.driving_at_visit && !b.worker_in_transit(step.id))
        {
            return;
        }
        let period = b.next_mission_interval(rules.general.harvest_ticks);
        miner.clock = WorkClock::Search(step.tick.saturating_add(period));
    }

    fn drive_to_ore(&mut self, b: &mut Battle, rules: &Rules, step: MinerStep) -> bool {
        let id = step.id;
        let tick = step.tick;
        let (x, y) = step.pos;
        let target = self.miners.get(&id).and_then(|m| m.target_ore);
        let Some((ox, oy)) = target else {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.phase = Phase::Idle;
            }
            return true;
        };

        let depleted = self.field.stock((ox, oy)) <= 0;
        let occupied = (x, y) != (ox, oy)
            && b.mineral_occupant(ox, oy)
                .is_some_and(|kind| kind != rera21_sim::battle::KIND_BASE);
        if (depleted || occupied)
            && self
                .miners
                .get(&id)
                .is_some_and(|m| m.profile.is_some() && matches!(m.clock, WorkClock::Cutting(_)))
        {
            // A live cutter finishes its approach even if a peer reaches
            // the same patch first. A reserved cell is not physical arrival.
            let reached = (x, y) == (ox, oy) || (occupied && chebyshev(x, y, ox, oy) == 1);
            if b.worker_in_transit(id) {
                return false;
            }
            if reached || self.miner_stuck(id, tick) {
                if b.worker_move_active(id, false) && step.side == SIDE_PLAYER {
                    b.stop(&[id]);
                }
                if let Some(miner) = self.miners.get_mut(&id) {
                    miner.phase = Phase::RescanOre;
                    miner.phase_tick = tick;
                    miner.target_ore = None;
                    miner.last_ore = None;
                    miner.skip_ore = Some((ox, oy));
                    miner.last_move_tick = None;
                    miner.last_scan_tick = None;
                }
                return false;
            }
            self.maybe_move(b, id, tick, ox, oy);
            return false;
        }
        if depleted {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.target_ore = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
            }
            return true;
        }

        // Searching revisits the worker at the mission rate while the
        // locomotor advances independently. A cutter crossing to a neighbouring
        // patch stays armed and does not pay the start-up interval a second time.
        self.visit_harvest(b, rules, step);
        let arrived = (x, y) == (ox, oy) && !b.worker_in_transit(id);
        if self.field.map_prices.contains_key(&(ox, oy))
            && let Some(miner) = self.miners.get_mut(&id)
            && miner.profile.is_some()
        {
            match miner.clock {
                WorkClock::Cutting(_) if arrived => {
                    // A loaded cutter can resume on the first visit after arrival.
                    miner.clock = WorkClock::Cutting(tick.saturating_add(1));
                }
                WorkClock::Cutting(_) => {}
                WorkClock::Search(due) if tick < due => {
                    if arrived {
                        miner.phase = Phase::AtOre;
                        return false;
                    }
                    // A displaced worker must travel back to the claim.
                    miner.phase = Phase::MovingToOre;
                }
                _ if arrived => {
                    miner.clock = WorkClock::Cutting(tick.saturating_add(cut_period(2)));
                }
                _ => {}
            }
        }

        // Must stand on the cell — no remote / through-air mining.
        if x == ox && y == oy {
            if !arrived {
                return false;
            }
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.phase = Phase::Harvesting;
                miner.phase_tick = tick;
                miner.last_move_tick = None;
                if miner.skip_ore == Some((ox, oy)) {
                    miner.skip_ore = None;
                }
            }
            return true;
        }

        // Target became unstandable (e.g. refinery footprint): drop immediately.
        if !ore_cell_standable(b, x, y, ox, oy) {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.skip_ore = Some((ox, oy));
                miner.target_ore = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_progress_tick = tick;
            }
            return true;
        }

        if self.miner_stuck(id, tick) {
            let failed = (ox, oy);
            // Temporarily skip the failed cell and hunt an alternative; retry later.
            if let Some((nx, ny)) =
                self.pick_ore(b, id, (x, y), rules.general.mineral.long_scan, Some(failed))
            {
                if let Some(miner) = self.miners.get_mut(&id) {
                    miner.skip_ore = Some(failed);
                    miner.target_ore = Some((nx, ny));
                    miner.last_move_tick = None;
                    miner.last_progress_tick = tick;
                }
                return true;
            }
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.skip_ore = Some(failed);
                miner.target_ore = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_progress_tick = tick;
            }
            return true;
        }

        self.maybe_move(b, id, tick, ox, oy);
        false
    }

    fn gather(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
    ) -> bool {
        let profiled = self.miners.get(&step.id).and_then(|m| m.profile).is_some();
        {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            if let WorkClock::Cutting(due) = miner.clock {
                if step.tick < due {
                    return false;
                }
            } else if profiled
                && miner
                    .last_gather_tick
                    .is_some_and(|last| step.tick.saturating_sub(last) < MOVE_PERIOD)
            {
                return false;
            }
            // Full/empty decisions run only after the wait gate (map docked path).
            if miner.is_full() {
                miner.finish_cut(step.tick);
                return true;
            }
        }

        let stock = self.field.ore.get(&step.pos).copied().unwrap_or(0);
        if stock <= 0 {
            return self.after_empty_cell(b, rules, meta, step, profiled);
        }

        // Map-bound cells use action counts + per-portion prices (not JSON amounts).
        if self.field.map_prices.contains_key(&step.pos) {
            return self.gather_map(b, rules, meta, step, stock, profiled);
        }

        if profiled {
            return self.gather_profiled(b, rules, meta, step, stock);
        }

        let take = self.field.take_stock(b, step.pos, GATHER_RATE as i32);
        if take > 0 {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.cargo = miner.cargo.saturating_add(take as u32).min(miner.capacity);
                miner.last_progress_tick = step.tick;
                miner.last_ore = Some(step.pos);
                // Standing on a real stocked cell: clear any stale skip for this pad.
                if miner.skip_ore == Some(step.pos) {
                    miner.skip_ore = None;
                }
                if miner.is_full() {
                    miner.phase = Phase::Idle;
                    miner.target_ore = None;
                    miner.last_scan_tick = None;
                    return true;
                }
            }
        }
        false
    }

    /// Map overlay gather: one action per attempt. `actions > 1` loads one portion
    /// at `map_prices`; `actions == 1` clears only (no cargo / loads). Emits dirty.
    fn gather_map(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
        actions: i32,
        profiled: bool,
    ) -> bool {
        let pos = step.pos;
        let price = self.field.map_prices.get(&pos).copied().unwrap_or(0);
        debug_assert_eq!(actions, self.field.stock(pos));
        let Some((load, left)) = self.field.take_map_action(b, pos) else {
            return false;
        };

        {
            let kind = self.field.kind_at(pos);
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            if load {
                if profiled {
                    miner.add_portion(kind, price);
                } else {
                    miner.cargo = miner.cargo.saturating_add(price).min(miner.capacity);
                }
            }
            if profiled {
                miner.last_gather_tick = Some(step.tick);
            }
            miner.last_progress_tick = step.tick;
            miner.last_ore = Some(pos);
            if miner.skip_ore == Some(pos) {
                miner.skip_ore = None;
            }
        }

        if profiled && load {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            miner.phase_tick = step.tick;
            let period = cut_period(rules.general.harvester_load_rate);
            miner.clock = WorkClock::Cutting(step.tick.saturating_add(period));
            return false;
        }
        if left <= 0 {
            return self.after_empty_cell(b, rules, meta, step, profiled);
        }
        false
    }

    /// Profiled gather: one portion per 15 ticks, priced by ore/gem value, no overdraw.
    fn gather_profiled(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
        stock: i32,
    ) -> bool {
        let kind = self.field.kind_at(step.pos);
        let price = self.cell_price(rules, step.pos);
        let take = self.field.take_stock(b, step.pos, price as i32);
        if take <= 0 {
            return false;
        }
        let left = stock - take;
        let depleted = left <= 0;
        {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            miner.add_portion(kind, take as u32);
            miner.last_gather_tick = Some(step.tick);
            miner.last_progress_tick = step.tick;
            miner.last_ore = Some(step.pos);
            if miner.skip_ore == Some(step.pos) {
                miner.skip_ore = None;
            }
            if miner.is_full() {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.last_scan_tick = None;
                return true;
            }
        }
        depleted && self.after_empty_cell(b, rules, meta, step, true)
    }

    fn after_empty_cell(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
        profiled: bool,
    ) -> bool {
        let Some(miner) = self.miners.get(&step.id) else {
            return false;
        };
        let loaded = !miner.is_empty();
        if profiled
            && !miner.is_full()
            && self
                .select_patch(b, step, rules.general.mineral.short_scan)
                .is_some()
        {
            return true;
        }

        // Once a nearby patch is exhausted, deliver even a partial load.
        // The idle pass must not replace this decision with a long search.
        if loaded
            && self
                .find_pad(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id)
                .is_some()
        {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.finish_cut(step.tick);
            }
            return true;
        }
        if !profiled
            && self
                .select_patch(b, step, rules.general.mineral.long_scan)
                .is_some()
        {
            return true;
        }
        if let Some(miner) = self.miners.get_mut(&step.id) {
            miner.phase = Phase::Idle;
            miner.target_ore = None;
            miner.skip_ore = None;
            miner.last_scan_tick = None;
        }
        true
    }

    fn cell_price(&self, rules: &Rules, pos: (i32, i32)) -> u32 {
        self.field.cell_price(rules.ore_value, rules.gem_value, pos)
    }

    /// Prefer player-forced pad, else closest ready same-owner dock (index cache).
    fn find_pad(
        &self,
        _b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        x: i32,
        y: i32,
        side: u8,
        miner_id: u32,
    ) -> Option<(i32, i32)> {
        self.docks.find_pad(
            rules,
            meta,
            x,
            y,
            side,
            miner_id,
            self.docks.forced_pad(miner_id),
        )
    }

    fn drive_to_refinery(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
    ) -> bool {
        let empty = self
            .miners
            .get(&step.id)
            .map(|m| m.is_empty())
            .unwrap_or(true);
        if empty && self.docks.forced_pad(step.id).is_none() {
            self.docks.release_for(step.id);
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ref = None;
                miner.target_ore = None;
                miner.last_scan_tick = None;
                miner.last_progress_tick = step.tick;
            }
            return true;
        }

        let finishing = self
            .miners
            .get(&step.id)
            .filter(|m| {
                matches!(
                    m.clock,
                    WorkClock::FinishingDrive
                        | WorkClock::EnterVisit {
                            finishing: true,
                            ..
                        }
                )
            })
            .and_then(|m| m.target_ref);
        if let Some(anchor) = self.docks.forced_pad(step.id).or(finishing) {
            let moving = b.worker_in_transit(step.id);
            if let Some(miner) = self.miners.get_mut(&step.id)
                && matches!(
                    miner.clock,
                    WorkClock::FinishingDrive
                        | WorkClock::EnterVisit {
                            finishing: true,
                            ..
                        }
                )
            {
                if self.docks.exact_dock(anchor) {
                    miner.visit_enter(b, step.tick, rules.general.enter_ticks);
                }
                // Movement owns this visit, including the last stride step.
                // Cancel the normal delay so Enter can retry next turn.
                miner.clock = if moving {
                    WorkClock::FinishingDrive
                } else {
                    // An Enter mission interrupting an active drive relinquishes
                    // its throttle here. A normal harvest cycle keeps it.
                    b.finish_worker_drive_for_recall(step.id);
                    WorkClock::Ready
                };
                return false;
            }
            if moving {
                return false;
            }
        }
        let cached = self.miners.get(&step.id).and_then(|m| m.target_ref);
        let (rx, ry) = match cached {
            Some(t)
                if self
                    .docks
                    .pad_still_valid(b, rules, meta, t.0, t.1, step.side, step.id) =>
            {
                t
            }
            _ => {
                self.docks.release_for(step.id);
                match self.find_pad(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id) {
                    Some(t) => {
                        if let Some(miner) = self.miners.get_mut(&step.id) {
                            miner.target_ref = Some(t);
                        }
                        t
                    }
                    None => {
                        if let Some(miner) = self.miners.get_mut(&step.id) {
                            miner.target_ref = None;
                            miner.phase = Phase::Idle;
                            miner.last_scan_tick = None;
                        }
                        return false;
                    }
                }
            }
        };
        let anchor = (rx, ry);

        let (fw, fh) = self
            .docks
            .footprint_at(rules, meta, rx, ry, step.side, step.id);
        let (dock_x, dock_y) = docking_tile(rx, ry, fw, fh);
        // Only maps without a registered walkable dock need the adjacency fallback.
        let exact = self.docks.exact_dock(anchor);
        if step.pos == (dock_x, dock_y)
            || (!exact && near_refinery(step.pos.0, step.pos.1, rx, ry, fw, fh))
        {
            if exact && b.worker_in_transit(step.id) {
                return false;
            }
            if self.docks.held_by_other(anchor, step.id) {
                // Another miner holds the slot: stay queued beside the pad.
                if let Some((qx, qy)) =
                    find_queue_cell(b, rx, ry, fw, fh, step.id, step.pos.0, step.pos.1)
                {
                    if (step.pos.0, step.pos.1) != (qx, qy) {
                        self.maybe_move(b, step.id, step.tick, qx, qy);
                    }
                }
                return false;
            }
            let _ = self.docks.try_reserve(anchor, step.id);
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Docking;
                miner.last_move_tick = None;
            }
            return true;
        }

        if self.miner_stuck(step.id, step.tick) {
            self.docks.release_for(step.id);
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.target_ref = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_progress_tick = step.tick;
            }
            return true;
        }

        // The two contact radii are alternatives. A manual Enter order has
        // already chosen its building and skips automatic contact selection.
        let limit = self.miners[&step.id].contact_range(rules);
        let too_far = self.docks.forced_pad(step.id).is_none()
            && self
                .docks
                .pad_id(anchor, step.side)
                .is_none_or(|pad| !b.refinery_in_range(step.id, pad, limit));
        let tile_blocked = docking_tile_blocked(b, dock_x, dock_y, step.id);
        let held_other = self.docks.held_by_other(anchor, step.id);
        let congested = held_other || tile_blocked || too_far;

        if congested {
            // Far / busy: do not reserve or chrono; join the queue ring first.
            if held_other || tile_blocked {
                // Keep any foreign hold intact; drop a stale self hold if we lost the pad.
            } else {
                // too_far alone: release so a closer peer can claim once we queue in.
                self.docks.release_for(step.id);
            }
            if let Some((qx, qy)) =
                find_queue_cell(b, rx, ry, fw, fh, step.id, step.pos.0, step.pos.1)
            {
                self.maybe_move(b, step.id, step.tick, qx, qy);
            }
            return false;
        }

        if !self.docks.try_reserve(anchor, step.id) {
            if let Some((qx, qy)) =
                find_queue_cell(b, rx, ry, fw, fh, step.id, step.pos.0, step.pos.1)
            {
                self.maybe_move(b, step.id, step.tick, qx, qy);
            }
            return false;
        }

        // Rules Teleporter + ChronoHarvTooFarDistance: exact recall when dock is ours.
        if self.try_chrono_recall(b, step, dock_x, dock_y, rules.general.enter_ticks) {
            return false;
        }

        self.maybe_move(b, step.id, step.tick, dock_x, dock_y);
        false
    }

    /// ReturnOre Docking: face engine 270° (east), then hand off to Unloading.
    /// Same-tick transition when already oriented / no body-turn binding.
    fn drive_docking(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
    ) -> bool {
        let empty = self
            .miners
            .get(&step.id)
            .map(|m| m.is_empty())
            .unwrap_or(true);
        if empty && self.docks.forced_pad(step.id).is_none() {
            self.docks.release_for(step.id);
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ref = None;
                miner.last_scan_tick = None;
            }
            return true;
        }
        let Some(anchor) = self.miners.get(&step.id).and_then(|m| m.target_ref) else {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
            }
            return true;
        };
        if !self
            .docks
            .pad_still_valid(b, rules, meta, anchor.0, anchor.1, step.side, step.id)
            || self.docks.held_by_other(anchor, step.id)
        {
            self.docks.release_for(step.id);
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::MovingToRefinery;
                miner.target_ref = None;
                miner.last_scan_tick = None;
            }
            return true;
        }
        let (fw, fh) = self
            .docks
            .footprint_at(rules, meta, anchor.0, anchor.1, step.side, step.id);
        if !near_refinery(step.pos.0, step.pos.1, anchor.0, anchor.1, fw, fh) {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::MovingToRefinery;
            }
            return true;
        }

        let exact = self.docks.exact_dock(anchor);
        // Validate the berth every tick. Enter issues a turn on its first
        // visit after landing and checks alignment on its next visit.
        let Some(miner) = self.miners.get_mut(&step.id) else {
            return false;
        };
        if matches!(miner.clock, WorkClock::Entering(due) if step.tick < due) {
            return false;
        }
        if exact {
            miner.visit_enter(b, step.tick, rules.general.enter_ticks);
        }
        if needs_dock_facing(b, step.id) {
            request_dock_facing(b, step.side, step.id);
            if let WorkClock::EnterVisit { due, .. } = miner.clock {
                miner.clock = WorkClock::Entering(due);
            }
            return false;
        }
        miner.phase = Phase::Unloading;
        miner.phase_tick = step.tick;
        miner.last_move_tick = None;
        if exact {
            // The aligned Enter visit changes the mission immediately.
            // Unload owns the next object turn and chooses its own rate.
            miner.clock = WorkClock::StartUnload(step.tick.saturating_add(1));
        }
        true
    }

    /// Teleport home when enabled, in range, dock free for self, and not yet adjacent.
    /// Land in the reserved berth itself when supported. Success ends the frame.
    /// Contact range was checked before reserving an automatic berth.
    fn try_chrono_recall(
        &mut self,
        b: &mut Battle,
        step: MinerStep,
        dock_x: i32,
        dock_y: i32,
        enter_ticks: u32,
    ) -> bool {
        let Some(profile) = self.miners.get(&step.id).and_then(|m| m.profile) else {
            return false;
        };
        if !profile.teleporter || profile.max_recall == 0 {
            return false;
        }
        let Some(anchor) = self.miners.get(&step.id).and_then(|m| m.target_ref) else {
            return false;
        };
        if self.docks.held_by_other(anchor, step.id) {
            return false;
        }
        if docking_tile_blocked(b, dock_x, dock_y, step.id) {
            return false;
        }
        let dist = chebyshev(step.pos.0, step.pos.1, dock_x, dock_y);
        if dist <= 1 {
            return false;
        }
        let land_x = if self.docks.exact_dock(anchor) {
            dock_x
        } else {
            dock_x.saturating_add(1)
        };
        let land_y = dock_y;
        if !b.recall_worker(step.id, land_x, land_y) {
            return false;
        }
        if self.docks.exact_dock(anchor)
            && let Some(miner) = self.miners.get_mut(&step.id)
        {
            miner.visit_enter(b, step.tick, enter_ticks);
            if let WorkClock::EnterVisit { due, .. } = miner.clock {
                miner.clock = WorkClock::Entering(due);
            }
        }
        true
    }

    /// Player: grant ledger. Computer: return amount for `tick_opponents` income.
    /// Settles one resource class per call (ore before gem) while the pad is ready.
    /// Destroyed / buildup / foreign pad keeps cargo and does not credit anyone.
    fn unload(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
        pos: (i32, i32),
    ) -> u32 {
        let (side, target, empty, bail) = {
            let Some(miner) = self.miners.get(&id) else {
                return 0;
            };
            (
                miner.side,
                miner.target_ref,
                miner.is_empty(),
                miner.next_bail(),
            )
        };
        let exact = target.is_some_and(|anchor| self.docks.exact_dock(anchor));
        let tick = b.tick_count();
        let dock_ok = match target {
            Some((rx, ry)) if self.docks.pad_still_valid(b, rules, meta, rx, ry, side, id) => {
                let (fw, fh) = self.docks.footprint_at(rules, meta, rx, ry, side, id);
                let in_range = if self.docks.exact_dock((rx, ry)) {
                    pos == docking_tile(rx, ry, fw, fh)
                } else {
                    near_refinery(pos.0, pos.1, rx, ry, fw, fh)
                };
                in_range && !self.docks.held_by_other((rx, ry), id)
            }
            _ => false,
        };
        if exact
            && dock_ok
            && let Some(miner) = self.miners.get_mut(&id)
        {
            miner.visit_unload(b, rules, tick);
            if matches!(miner.clock, WorkClock::StartUnload(_)) {
                return 0;
            }
        }
        let dumping = match self.miners.get(&id).map(|m| m.clock) {
            Some(WorkClock::Dumping(due)) if exact => Some(due),
            _ => None,
        };
        if empty && dock_ok && dumping.is_some_and(|due| tick <= due) {
            return 0;
        }
        if empty || bail.is_none() {
            self.docks.release_for(id);
            self.docks.clear_force(id);
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.clear_cargo();
                miner.last_gather_tick = None;
                if !dock_ok || !matches!(miner.clock, WorkClock::Restart(_)) {
                    miner.clock = WorkClock::Ready;
                }

                miner.target_ref = None;
                miner.target_ore = None;
                miner.prefer_return = false;
                miner.explicit_gather = false;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_move_tick = None;
            }
            return 0;
        }
        let (kind, raw) = bail.unwrap();

        if !dock_ok {
            self.docks.release_for(id);
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.clock = WorkClock::Ready;
                miner.target_ref = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_move_tick = None;
                miner.prefer_return = true;
            }
            return 0;
        }

        // Settle one resource class each time the dump stage completes.
        // A final empty stage releases the berth before the next search.
        let Some(miner) = self.miners.get_mut(&id) else {
            return 0;
        };
        if dumping.is_some_and(|due| tick < due) {
            return 0;
        }
        let stored = miner.loads;
        let mut amount = self.docks.settle_purifiers(rules, side, raw);
        miner.take_bail(kind, raw);
        if exact {
            miner.clock =
                WorkClock::Dumping(tick.saturating_add(rules.general.harvester_dump_ticks.max(1)));
        }
        if !exact {
            // Abstract economies without a map berth settle all classes at once.
            while let Some((next, credits)) = miner.next_bail() {
                amount = amount.saturating_add(self.docks.settle_purifiers(rules, side, credits));
                miner.take_bail(next, credits);
            }
        }
        b.score_harvest(side, stored.saturating_sub(miner.loads));
        if !exact && miner.ore_loads == 0 && miner.gem_loads == 0 {
            miner.clear_cargo();
            miner.last_gather_tick = None;
            miner.clock = WorkClock::Ready;
            miner.target_ref = None;
            miner.target_ore = None;
            miner.prefer_return = false;
            miner.explicit_gather = false;
            miner.phase = Phase::Idle;
            miner.last_scan_tick = None;
            miner.last_move_tick = None;
            self.docks.defer_release(id);
            self.docks.clear_force(id);
        }
        if side == SIDE_PLAYER {
            b.grant(amount);
            0
        } else {
            amount
        }
    }

    fn maybe_move(&mut self, b: &mut Battle, id: u32, tick: u32, x: i32, y: i32) {
        let Some(miner) = self.miners.get_mut(&id) else {
            return;
        };
        let due = match miner.last_move_tick {
            None => true,
            Some(last) => tick.saturating_sub(last) >= MOVE_PERIOD,
        };
        if !due {
            return;
        }
        let side = miner.side;
        miner.last_move_tick = Some(tick);
        if side == SIDE_PLAYER {
            if b.player_order_target(id) == Some(super::OrderTarget::Move { x, y }) {
                return;
            }
            b.move_to(&[id], x, y);
        } else {
            b.ai_move_for(side, &[id], x, y);
        }
    }

    fn miner_stuck(&self, id: u32, tick: u32) -> bool {
        self.miners
            .get(&id)
            .map(|m| tick.saturating_sub(m.last_progress_tick) >= STUCK_TICKS)
            .unwrap_or(false)
    }

    /// Prefer a standable ore cell, temporarily honoring `skip_ore`; if nothing
    /// else remains, clear the skip and retry so a failed pad can be reconsidered.
    /// After unload, `last_ore` wins when still stocked and standable.
    fn claim_ore(&mut self, b: &mut Battle, step: MinerStep, radius: u16) -> Option<(i32, i32)> {
        let MinerStep {
            id, pos: (x, y), ..
        } = step;
        let (skip, last) = self
            .miners
            .get(&id)
            .map(|m| (m.skip_ore, m.last_ore))
            .unwrap_or((None, None));
        if let Some((ox, oy)) = last {
            if skip != Some((ox, oy))
                && self.field.ore.get(&(ox, oy)).copied().unwrap_or(0) > 0
                && ore_cell_standable(b, x, y, ox, oy)
                && (b.terrain_grid().is_none()
                    || b.same_island(
                        CellLevel {
                            x,
                            y,
                            bridge: b.unit_on_bridge(id),
                        },
                        CellLevel::ground(ox, oy),
                        id,
                    ))
            {
                return Some((ox, oy));
            }
        }
        if let Some(picked) = self.pick_ore(b, id, step.pos, radius, skip) {
            return Some(picked);
        }
        if skip.is_some() {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.skip_ore = None;
            }
            return self.pick_ore(b, id, step.pos, radius, None);
        }
        None
    }

    fn pick_ore(
        &self,
        b: &mut Battle,
        id: u32,
        (x, y): (i32, i32),
        radius: u16,
        exclude: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let mut island = None;
        self.field.scan((x, y), radius, exclude, |ox, oy| {
            ore_cell_standable(b, x, y, ox, oy)
                && island
                    .get_or_insert_with(|| b.island_id(x, y, b.unit_on_bridge(id), id))
                    .is_none_or(|start| b.island_id(ox, oy, false, id) == Some(start))
        })
    }
}

/// True when a 1×1 miner can stand on `(ox,oy)`. The caller's current cell is
/// always allowed (self-occupancy would otherwise fail `can_place`).
fn ore_cell_standable(b: &Battle, from_x: i32, from_y: i32, ox: i32, oy: i32) -> bool {
    if ox == from_x && oy == from_y {
        return true;
    }
    b.can_place(ox, oy, 1, 1)
}

#[cfg(test)]
fn is_harvester(type_id: &str, rules: &Rules) -> bool {
    if let Some(techno) = rules.get(type_id) {
        if techno.harvester {
            return true;
        }
    }
    named_harvester(type_id)
}

fn named_harvester(type_id: &str) -> bool {
    eq_id(type_id, "HARV") || eq_id(type_id, "CMIN") || eq_id(type_id, "HORV")
}

fn named_refinery(type_id: &str) -> bool {
    eq_id(type_id, "GAREFN") || eq_id(type_id, "NAREFN") || eq_id(type_id, "YAREFN")
}

fn eq_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl Harvest {
    /// Drop ore-dock holds whose pad is no longer a ready mining dock.
    fn reap_stale_dock_holders(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        // Reuse sync scratch as (miner_id, ax, ay, side) rows for dead pads.
        self.scratch_sync.clear();
        for (&(ax, ay), &miner_id) in self.docks.holders.iter() {
            let side = self.miners.get(&miner_id).map(|m| m.side);
            let alive = match side {
                Some(side) => self
                    .docks
                    .pad_still_valid(b, rules, meta, ax, ay, side, miner_id),
                None => false,
            };
            if !alive {
                self.scratch_sync
                    .push((miner_id, ax, ay, side.unwrap_or(0)));
            }
        }
        for i in 0..self.scratch_sync.len() {
            let (miner_id, ax, ay, _) = self.scratch_sync[i];
            self.docks.holders.remove(&(ax, ay));
            if let Some(miner) = self.miners.get_mut(&miner_id) {
                if miner.target_ref == Some((ax, ay)) {
                    miner.target_ref = None;
                }
            }
        }
    }
}

/// Ownership transfer: adopt new side, drop dock/ore reservations, keep cargo.
/// Half-full (or any) cargo prefers return to the new owner's ready dock.
fn apply_owner_change(miner: &mut Miner, new_side: u8) {
    miner.side = new_side;
    miner.target_ore = None;
    miner.target_ref = None;
    miner.skip_ore = None;
    miner.last_move_tick = None;
    miner.last_scan_tick = None;
    miner.clock = WorkClock::Ready;
    miner.explicit_gather = false;
    miner.prefer_return = !miner.is_empty();
    miner.phase = Phase::Idle;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;
    use rera21_sim::battle::{KIND_BASE, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit};
    use std::collections::BTreeMap;

    fn meta_entry(id: u32, type_id: &str) -> (u32, UnitMeta) {
        (
            id,
            UnitMeta {
                type_id: Some(type_id.to_string()),
                max_hp: None,
                sight: None,
            },
        )
    }

    fn insert_meta(map: &mut HashMap<u32, UnitMeta>, id: u32, type_id: &str) {
        let (k, v) = meta_entry(id, type_id);
        map.insert(k, v);
    }

    fn test_rules() -> Rules {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "HARV".into()), ("1".into(), "CMIN".into())],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GAREFN".into()), ("1".into(), "NAREFN".into())],
        );
        sections.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        sections.insert(
            "CMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("ResourceGatherer".into(), "yes".into()),
            ],
        );
        sections.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        sections.insert(
            "NAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        Rules::new(&sections)
    }

    /// Profiled miners: HARV storage 2 (no chrono), CMIN storage 3 + teleporter.
    fn profile_rules(max_recall: &str) -> Rules {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "HARV".into()), ("1".into(), "CMIN".into())],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GAREFN".into()), ("1".into(), "NAREFN".into())],
        );
        sections.insert(
            "General".into(),
            vec![("ChronoHarvTooFarDistance".into(), max_recall.into())],
        );
        sections.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        sections.insert("Cruentus".into(), vec![("Value".into(), "50".into())]);
        sections.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        sections.insert(
            "CMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "3".into()),
                ("Teleporter".into(), "yes".into()),
            ],
        );
        sections.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        sections.insert(
            "NAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        Rules::new(&sections)
    }

    fn open_battle(units: Vec<Unit>) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        battle.set_economy(1000);
        battle
    }

    #[test]
    fn economic_roles_refresh_across_morph_worker_capture_buildup_and_birth() {
        use rera21_sim::battle::KIND_INFANTRY;
        let sections: Sections = serde_json::from_value(serde_json::json!({
            "InfantryTypes": [["0", "DIG"], ["1", "CREW"]],
            "VehicleTypes": [["0", "FERRY"]],
            "BuildingTypes": [["0", "COMPLEX"], ["1", "PLANT"]],
            "DIG": [["Strength", "100"], ["ResourceGatherer", "yes"]],
            "CREW": [["Strength", "100"]],
            "FERRY": [["Strength", "300"], ["Refinery", "yes"]],
            "COMPLEX": [["Strength", "500"], ["Refinery", "yes"], ["OrePurifier", "yes"],
                        ["Harvester", "yes"], ["Enslaves", "CREW"], ["SlavesNumber", "1"]],
            "PLANT": [["Strength", "500"], ["Refinery", "yes"], ["OrePurifier", "yes"]]
        }))
        .unwrap();
        let rules = Rules::new(&sections);
        let unit = |id, side, kind, x| Unit {
            id,
            side,
            kind,
            x,
            y: 4,
            hp: 100,
        };
        let mut b = open_battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1),
            unit(2, SIDE_ENEMY, KIND_TANK, 8),
            unit(3, SIDE_PLAYER, KIND_BASE, 4),
        ]);
        let mut meta = HashMap::from([
            meta_entry(1, "CREW"),
            meta_entry(2, "FERRY"),
            meta_entry(3, "COMPLEX"),
        ]);
        let mut h = Harvest::default();
        h.prepare(&mut b, &rules, &meta, Pass::Both);
        assert!(h.slaves.is_master(3));
        assert!(h.miners.is_empty(), "a crew master must not also auto-mine");
        assert_eq!(h.docks.settle_purifiers(&rules, SIDE_PLAYER, 100), 125);
        assert_eq!(
            h.docks.find_pad(&rules, &meta, 1, 4, SIDE_ENEMY, 1, None),
            Some((8, 4))
        );
        assert_eq!(
            h.docks.find_pad(&rules, &meta, 1, 4, SIDE_PLAYER, 1, None),
            Some((4, 4))
        );

        insert_meta(&mut meta, 1, "dig");
        insert_meta(&mut meta, 3, "PLANT");
        assert!(b.begin_buildup(3, 3));
        h.prepare(&mut b, &rules, &meta, Pass::Both);
        assert!(!h.slaves.is_master(3));
        assert_eq!(h.miners[&1].side, SIDE_PLAYER);
        assert_eq!(h.docks.settle_purifiers(&rules, SIDE_PLAYER, 100), 100);
        assert_eq!(
            h.docks.find_pad(&rules, &meta, 1, 4, SIDE_PLAYER, 1, None),
            None
        );

        assert!(b.power_capture(1, SIDE_ENEMY));
        assert!(b.reinforce(unit(4, SIDE_PLAYER, KIND_INFANTRY, 10)));
        insert_meta(&mut meta, 4, "DIG");
        h.prepare(&mut b, &rules, &meta, Pass::Both);
        assert_eq!(h.miners[&1].side, SIDE_ENEMY);
        assert_eq!(h.miners[&4].side, SIDE_PLAYER);
        assert_eq!(h.miners.len(), 2);
    }

    #[test]
    fn new_ignores_non_positive_and_merges_cells() {
        let h = Harvest::new(&[[1, 2, 3], [1, 2, 4], [5, 5, 0], [6, 6, -1]]);
        assert_eq!(h.field.ore.get(&(1, 2)).copied(), Some(7));
        assert!(!h.field.ore.contains_key(&(5, 5)));
        assert!(h.depleted().is_empty());
    }

    #[test]
    fn depleted_reports_sorted_cells_after_gather() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[3, 3, 2], [8, 8, 5]]);

        // Stand on ore: two gather ticks drain the cell.
        harvest.tick(&mut b, &rules, &meta);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.depleted(), vec![[3, 3]]);
        assert!(!harvest.field.ore.contains_key(&(3, 3)));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(2));
    }

    #[test]
    fn resumed_search_dispatches_on_the_due_drive_visit() {
        let rules = profile_rules("12");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        for after_unload in [false, true] {
            let mut b = open_battle(vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            }]);
            b.set_campaign(true);
            let mut harvest = Harvest::new(&[]);
            harvest.set_map_ore(&[[9, 0, 9, 25]]);
            harvest.bind_player_miners(&mut b, &rules, &meta, &[]);
            if after_unload {
                harvest.miners.get_mut(&1).unwrap().clock = WorkClock::Restart(2);
            } else {
                harvest.interrupt(&[1], b.tick_count());
            }
            harvest.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert!(b.order_idle(1));
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            assert!(b.order_idle(1));

            harvest.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].target_ore, Some((9, 0)));
            assert_eq!(harvest.miners[&1].last_move_tick, Some(2));
            assert!(!b.order_idle(1));
            b.tick();
            assert_eq!((b.units()[0].x, b.units()[0].y), (1, 0));
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].phase, Phase::MovingToOre);
            assert_eq!(harvest.miners[&1].last_move_tick, Some(2));
            assert!(harvest.miners[&1].is_empty());
            assert!(harvest.field.dirty.is_empty());
        }
    }

    #[test]
    fn cutter_exhaustion_starts_the_next_drive_without_a_second_pickup() {
        let rules = map_ore_rules("8");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 4,
            y: 4,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        let mut h = Harvest::new(&[]);
        h.set_map_ore(&[[4, 4, 1, 20], [7, 4, 3, 20]]);
        h.bind_player_miners(&mut b, &rules, &meta, &[]);
        h.tick(&mut b, &rules, &meta);
        for tick in 1..=38 {
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            if tick == 38 {
                assert_eq!(h.miners[&1].target_ore, Some((7, 4)));
                assert_eq!(h.miners[&1].last_move_tick, Some(tick));
                assert!(!b.order_idle(1));
            }
            b.tick();
            h.tick(&mut b, &rules, &meta);
            assert_eq!(h.miners[&1].loads, u32::from(tick >= 19));
        }
        assert!(h.field.depleted.contains(&(4, 4)));
        assert_eq!(h.field.ore[&(7, 4)], 4);
    }

    #[test]
    fn player_order_on_the_restart_tick_keeps_control() {
        let rules = profile_rules("12");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[9, 0, 9, 25]]);
        harvest.bind_player_miners(&mut b, &rules, &meta, &[]);
        harvest.interrupt(&[1], b.tick_count());
        b.tick();
        b.move_to(&[1], 0, 9);
        harvest.dispatch_harvest_routes(&mut b, &rules, &meta);
        assert!(harvest.miners[&1].target_ore.is_none());
        b.tick();
        assert_eq!((b.units()[0].x, b.units()[0].y), (0, 1));
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners[&1].phase, Phase::Interrupted);
    }

    #[test]
    fn manual_route_stays_in_control_until_arrival_then_resumes_at_new_field() {
        let rules = profile_rules("12");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[0, 0, 9, 25], [10, 0, 9, 25]]);
        for _ in 0..19 {
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].cargo, 0, "cut still in progress");
            assert!(harvest.field.dirty.is_empty());
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners[&1].cargo, 25);
        b.move_to(&[1], 9, 0);
        harvest.interrupt(&[1], b.tick_count());
        // No synthetic timer may retract a live route.
        for _ in 0..200 {
            if !b.worker_order_active(1) {
                break;
            }
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].phase, Phase::Interrupted);
            assert_eq!(harvest.miners[&1].cargo, 25);
            b.tick();
        }
        assert_eq!(b.units()[0].x, 9);
        for _ in 0..80 {
            harvest.tick(&mut b, &rules, &meta);
            if harvest.miners[&1].cargo > 25 {
                break;
            }
            b.tick();
        }
        assert_eq!(harvest.field.stock((0, 0)), 9);
        assert_eq!(harvest.field.stock((10, 0)), 9);
    }

    #[test]
    fn unload_near_refinery_grants_without_spawning_credits_from_nothing() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        // GAREFN is 4x3 at anchor (2,2) → footprint [2..5]x[2..4], dock (5,3).
        // Park adjacent to the footprint edge (not map 0,0, not sitting idle on ore).
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(6, 3, 0, SIDE_PLAYER, None);
            m.cargo = 7;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before + 7);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert!(harvest.miners.get(&1).unwrap().is_empty());
    }

    #[test]
    fn no_refinery_keeps_cargo_and_does_not_grant() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");

        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 3,
            y: 3,
            hp: 100,
            kind: KIND_TANK,
        }];
        let mut b = open_battle(units);
        let before = b.credits();
        let mut harvest = Harvest::new(&[[3, 3, 1]]);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(1));
        assert_eq!(b.credits(), before);
    }

    #[test]
    fn dead_harvester_is_reaped() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");

        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 100,
            kind: KIND_TANK,
        }];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[2, 2, 5]]);
        harvest.tick(&mut b, &rules, &meta);
        assert!(harvest.miners.contains_key(&1));

        // Simulate death with a fresh battle that only holds a zero-hp hull.
        let dead = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 0,
            kind: KIND_TANK,
        }];
        let mut b = Battle::new(4, 4, dead, vec![false; 16]);
        b.set_economy(0);
        harvest.tick(&mut b, &rules, &meta);
        assert!(!harvest.miners.contains_key(&1));
    }

    #[test]
    fn named_cmin_counts_as_harvester_without_flag_conflict() {
        assert!(named_harvester("cmin"));
        assert!(named_refinery("narefn"));
        let rules = test_rules();
        assert!(is_harvester("CMIN", &rules));
        assert!(is_refinery("NAREFN", &rules));
    }

    #[test]
    fn automatic_search_compares_entire_deposits_within_the_first_standable_ring() {
        let mut field = OreField::default();
        for d in [1, 2, 5] {
            field.set_map_ore(&[[6 - d, 6, 1, 50], [6 + d, 6, 11, 25], [6, 0, 11, 1000]]);
            let best = (6 + d, 6);
            assert_eq!(field.scan((6, 6), 9, None, |_, _| true), Some(best));
            assert_eq!(field.scan((6, 6), d as u16, None, |_, _| true), None);
            assert_eq!(
                field.scan((6, 6), 6, Some(best), |_, _| true),
                Some((6 - d, 6))
            );
            assert_eq!(field.scan((6, 6), 9, None, |_, y| y == 0), Some((6, 0)));
        }
        field.set_map_ore(&[[6, 6, 0, 1], [5, 6, 1, 25]]);
        assert_eq!(field.scan((6, 6), 0, None, |_, _| false), Some((6, 6)));
        assert_eq!(field.scan((6, 6), 1, Some((6, 6)), |_, _| true), None);
    }

    #[test]
    fn equal_value_ring_uses_first_edge_visit_including_corners() {
        for r in 1..=5 {
            let mut order = Vec::new();
            for offset in -r..=r {
                for pos in [(offset, -r), (offset, r), (-r, offset), (r, offset)] {
                    if !order.contains(&pos) {
                        order.push(pos);
                    }
                }
            }
            let mut field = OreField::default();
            for &pos in &order {
                field.ore.insert(pos, 3);
            }
            for pos in order {
                assert_eq!(field.scan((0, 0), 6, None, |_, _| true), Some(pos));
                field.ore.remove(&pos);
            }
        }
    }

    #[test]
    fn placed_ai_miner_guards_until_its_own_house_can_receive_ore() {
        let mut rules = map_ore_rules("8");
        rules.general.mineral.long_scan = 6;
        let meta = HashMap::from([meta_entry(1, "HARV"), meta_entry(2, "NAREFN")]);
        for (pad_owner, harvest) in [(17, true), (18, false)] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_ENEMY,
                    x: 1,
                    y: 2,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    x: 8,
                    y: 7,
                    hp: 500,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(true);
            b.configure_mission_houses(Some(0), []);
            b.assign_mission_house(1, 17);
            b.assign_mission_house(2, pad_owner);
            b.scenario_ground_guard(1, 26);
            let mut h = Harvest::default();
            h.set_map_ore(&[[5, 2, 1, 25]]);
            h.bind_player_miners(&mut b, &rules, &meta, &[1]);
            assert_eq!(h.miners[&1].phase, Phase::Stationed);
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            b.tick();
            h.visit_missions(&mut b, &rules, &meta);
            h.tick_opponents(&mut b, &rules, &meta, &mut [0; 256]);
            assert_eq!(h.miners[&1].target_ore, None);
            assert_eq!(
                h.miners[&1].clock,
                if harvest {
                    WorkClock::Restart(2)
                } else {
                    WorkClock::PlacedGuard
                }
            );
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert_eq!(h.miners[&1].target_ore, harvest.then_some((5, 2)));
        }
    }

    #[test]
    fn placed_harvest_dispatches_before_drive_but_never_replaces_a_player_target() {
        let mut rules = map_ore_rules("8");
        rules.general.mineral.long_scan = 6;
        let meta = HashMap::from([meta_entry(1, "HARV")]);
        for (distance, manual, expected) in [
            (5, false, Some((6, 2))),
            (6, false, None),
            (5, true, Some((9, 3))),
        ] {
            let mut b = open_battle(vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 100,
                kind: KIND_TANK,
            }]);
            b.set_campaign(true);
            let mut h = Harvest::default();
            h.set_map_ore(&[[1 + distance, 2, 1, 25], [9, 3, 1, 50]]);
            h.bind_player_miners(&mut b, &rules, &meta, &[]);
            h.start_harvesting(&mut b, &rules, &meta, &[1]);
            if manual {
                h.gather_at(&mut b, &[1], 9, 3, 0);
            }
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert_eq!(h.miners[&1].target_ore, expected);
            if !manual {
                assert_eq!(b.order_idle(1), expected.is_none());
            }
        }
    }

    #[test]
    fn redirected_cutter_rescans_near_the_contested_patch_after_settling() {
        let mut rules = map_ore_rules("8");
        rules.general.mineral.short_scan = 2;
        let meta = HashMap::from([meta_entry(1, "HARV")]);
        for (depleted, cancel) in [(false, false), (true, false), (true, true)] {
            let mut b = open_battle(vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            }]);
            b.set_campaign(true);
            let mut h = Harvest::default();
            h.set_map_ore(&[[1, 4, 11, 25], [7, 4, 1, 50], [5, 5, 1, 25]]);
            h.bind_player_miners(&mut b, &rules, &meta, &[]);
            let m = h.miners.get_mut(&1).unwrap();
            m.phase = Phase::Harvesting;
            m.clock = WorkClock::Cutting(17);
            m.last_ore = Some((1, 4));
            m.add_portion(ResourceKind::Ore, 25);
            // The second vehicle takes the cell after admission.
            h.gather_at(&mut b, &[1], 7, 4, 0);
            let other = Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 7,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            };
            assert!(b.reinforce_exact(other, rera21_sim::battle::MOBILITY_LAND));
            assert_eq!(h.miners[&1].clock, WorkClock::Cutting(17));
            assert_eq!(h.miners[&1].last_ore, None);
            if depleted {
                h.field.ore.remove(&(7, 4));
                h.field.map_prices.remove(&(7, 4));
            }
            h.tick(&mut b, &rules, &meta);
            assert_eq!(h.miners[&1].phase, Phase::RescanOre);
            assert!(h.order_target(1).is_none());
            if cancel {
                h.stop(&mut b, &[1], rules.general.guard_ground_ticks);
            }
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert_eq!(h.miners[&1].target_ore, (!cancel).then_some((5, 5)));
            assert_eq!(h.miners[&1].cargo, 25);
            assert!(h.presentation(1, 1).unwrap().gathering.is_none());
        }
    }

    #[test]
    fn partial_load_returns_on_the_next_visit_when_only_distant_stock_remains() {
        let rules = map_ore_rules("8");
        let meta = HashMap::from([meta_entry(1, "HARV"), meta_entry(2, "GAREFN")]);
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 6,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 100,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        let mut h = Harvest::default();
        h.set_map_ore(&[[3, 6, 1, 50], [9, 6, 11, 25]]);
        h.bind_player_miners(&mut b, &rules, &meta, &[]);
        for _ in 1..=39 {
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            b.tick();
            h.visit_missions(&mut b, &rules, &meta);
            h.tick(&mut b, &rules, &meta);
        }
        assert_eq!(h.miners[&1].clock, WorkClock::LeavingPatch(40));
        assert_eq!(h.miners[&1].loads, 1);
        assert_eq!(h.miners[&1].target_ore, None);
        b.tick();
        h.visit_missions(&mut b, &rules, &meta);
        assert!(matches!(h.miners[&1].clock, WorkClock::Returning(due) if due > 40));
        h.tick(&mut b, &rules, &meta);
        assert!(h.miners[&1].prefer_return);
        assert_eq!(h.miners[&1].target_ore, None);
    }

    #[test]
    fn pick_ore_is_deterministic_for_equal_distance() {
        let mut b = open_battle(vec![]);
        let h = Harvest::new(&[[5, 0, 1], [0, 5, 1], [3, 4, 1]]);
        // From origin, (3,4) and (5,0)/(0,5) — chebyshev 4 vs 5; prefer (3,4).
        assert_eq!(h.pick_ore(&mut b, 1, (0, 0), 6, None), Some((3, 4)));
        // At offset zero the lower edge precedes the right edge.
        let h2 = Harvest::new(&[[5, 0, 1], [0, 5, 1]]);
        assert_eq!(h2.pick_ore(&mut b, 1, (0, 0), 6, None), Some((0, 5)));
    }

    /// Release repro: miner at (27,3) must not lock onto ore under GAREFN pad
    /// (26,0)–(29,2); adjacent (28,3) is standable. Both sides share the filter.
    /// Gathering requires standing on the cell (no remote drain) and conserves stock.
    #[test]
    fn ore_pick_skips_refinery_footprint_and_conserves_stock() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        // GAREFN 4×3 at (26,0) covers [26..29]×[0..2]; (28,2) is under the pad.
        let w = 40i32;
        let h = 8i32;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 27,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 26,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 31,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 20,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let blocked = vec![false; (w * h) as usize];
        let mut b = Battle::new(w, h, units, blocked);
        b.set_economy(1000);
        b.set_campaign(true);
        assert!(
            b.reserve_structure(2, 4, 3),
            "GAREFN footprint must reserve (26,0)-(29,2)"
        );
        assert!(
            !b.can_place(28, 2, 1, 1),
            "precondition: (28,2) blocked by refinery"
        );
        assert!(
            b.can_place(28, 3, 1, 1),
            "precondition: (28,3) free for a 1×1 miner"
        );

        // Without can_place, equal chebyshev would prefer (28,2) over (28,3).
        assert_eq!(
            chebyshev(27, 3, 28, 2),
            chebyshev(27, 3, 28, 3),
            "equal distance is the trap that previously locked onto the pad"
        );

        let mut harvest = Harvest::new(&[[28, 2, 50], [28, 3, 40]]);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ore),
            Some((28, 3)),
            "player must pick standable (28,3), not pad ore (28,2)"
        );

        let _ = harvest.tick_enemy(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&10).and_then(|m| m.target_ore),
            Some((28, 3)),
            "enemy must use the same standable ore filter"
        );

        // Conservation + no remote mining: stand on free ore, drain only that cell.
        let gather_units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 28,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 26,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b_gather = Battle::new(w, h, gather_units, vec![false; (w * h) as usize]);
        b_gather.set_economy(1000);
        b_gather.set_campaign(true);
        assert!(b_gather.reserve_structure(2, 4, 3));
        let mut gather_harvest = Harvest::new(&[[28, 2, 50], [28, 3, 40]]);
        let stock_before: i32 = gather_harvest.field.ore.values().copied().sum();
        gather_harvest.tick(&mut b_gather, &rules, &meta);
        assert_eq!(
            gather_harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Harvesting)
        );
        assert_eq!(gather_harvest.miners.get(&1).map(|m| m.cargo), Some(1));
        assert_eq!(gather_harvest.field.ore.get(&(28, 3)).copied(), Some(39));
        assert_eq!(
            gather_harvest.field.ore.get(&(28, 2)).copied(),
            Some(50),
            "must not drain pad ore without standing on it"
        );
        let cargo = i32::try_from(gather_harvest.miners[&1].cargo).unwrap();
        let stock_after: i32 = gather_harvest.field.ore.values().copied().sum();
        assert_eq!(stock_after + cargo, stock_before);
    }

    #[test]
    fn stuck_ore_target_is_skipped_for_alternative() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let w = 40i32;
        let h = 8i32;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 27,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 26,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let blocked = vec![false; (w * h) as usize];
        let mut b = Battle::new(w, h, units, blocked);
        b.set_economy(1000);
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 4, 3));

        let mut harvest = Harvest::new(&[[28, 2, 20], [28, 3, 20], [30, 3, 20]]);
        // Seed a miner already chasing the unreachable pad cell past STUCK_TICKS.
        harvest.miners.insert(1, {
            let mut m = Miner::new(27, 3, 0, SIDE_PLAYER, None);
            m.phase = Phase::MovingToOre;
            m.target_ore = Some((28, 2));
            m.last_progress_tick = 0;
            m
        });
        // Advance battle clock without moving the unit so stuck fires.
        for _ in 0..STUCK_TICKS {
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        let target = harvest.miners.get(&1).and_then(|m| m.target_ore);
        assert_ne!(target, Some((28, 2)), "stuck pad target must be dropped");
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.skip_ore),
            Some((28, 2)),
            "failed cell is remembered for a temporary skip"
        );
        assert!(
            target == Some((28, 3)) || target == Some((30, 3)),
            "must retarget a standable alternative, got {target:?}"
        );
    }

    #[test]
    fn tick_alone_does_not_control_enemy_miners() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 7,
                y: 5,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[5, 5, 4]]);
        let before = harvest.field.ore.get(&(5, 5)).copied();

        harvest.tick(&mut b, &rules, &meta);
        harvest.tick(&mut b, &rules, &meta);

        assert!(harvest.miners.contains_key(&1));
        assert!(
            !harvest.miners.contains_key(&10),
            "player tick must not register enemy miners"
        );
        assert_eq!(
            harvest.field.ore.get(&(5, 5)).copied(),
            before,
            "enemy standing on ore must not drain without tick_enemy"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
    }

    #[test]
    fn both_sides_gather_share_stock_and_depleted() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        // Separate patches so each side drains its own cell into the shared map.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 10,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let credits_before = b.credits();
        let mut harvest = Harvest::new(&[[2, 2, 2], [8, 8, 3]]);
        let mut enemy_income_total = 0u32;

        harvest.tick(&mut b, &rules, &meta);
        enemy_income_total =
            enemy_income_total.saturating_add(harvest.tick_enemy(&mut b, &rules, &meta));
        assert_eq!(enemy_income_total, 0);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(1));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(1));
        assert_eq!(harvest.field.ore.get(&(2, 2)).copied(), Some(1));
        assert_eq!(harvest.field.ore.get(&(8, 8)).copied(), Some(2));

        // One player/enemy pair per battle frame — no same-tick double drive.
        harvest.tick(&mut b, &rules, &meta);
        enemy_income_total =
            enemy_income_total.saturating_add(harvest.tick_enemy(&mut b, &rules, &meta));
        harvest.tick(&mut b, &rules, &meta);
        enemy_income_total =
            enemy_income_total.saturating_add(harvest.tick_enemy(&mut b, &rules, &meta));

        assert_eq!(harvest.depleted(), vec![[2, 2], [8, 8]]);
        assert!(!harvest.field.ore.contains_key(&(2, 2)));
        assert!(!harvest.field.ore.contains_key(&(8, 8)));

        // Miner near a same-side real refinery may auto-unload; conserve totals
        // on each side's own channel (player ledger vs tick_enemy income).
        let player_cargo = harvest.miners.get(&1).map(|m| m.cargo).unwrap_or(0);
        let player_gain = b.credits().saturating_sub(credits_before);
        assert_eq!(
            player_cargo.saturating_add(player_gain),
            2,
            "player cargo + ledger gain must equal the 2-ore patch"
        );
        let enemy_cargo = harvest.miners.get(&10).map(|m| m.cargo).unwrap_or(0);
        assert_eq!(
            enemy_income_total.saturating_add(enemy_cargo),
            3,
            "enemy tick_enemy income + cargo must equal the 3-ore patch"
        );
    }

    #[test]
    fn enemy_unload_returns_income_without_player_grant() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        // Keep a living player so skirmish does not auto-end; enemy docks at NAREFN.
        // NAREFN 4x3 at (2,8) → footprint [2..5]x[8..10]; park at (6,9).
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 9, 0, SIDE_ENEMY, None);
            m.cargo = 9;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 8));
            m
        });

        let income = harvest.tick_enemy(&mut b, &rules, &meta);
        assert_eq!(income, 9);
        assert_eq!(b.credits(), before, "enemy unload must not grant player");
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(0));
        assert!(
            !harvest.miners.contains_key(&1),
            "tick_enemy must not register player miners"
        );
    }

    #[test]
    fn each_side_docks_own_refinery_not_foreign() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        // Player refinery near enemy miner; enemy must still target NAREFN.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 4,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 9, 0, SIDE_ENEMY, None);
            m.cargo = 4;
            m.phase = Phase::Idle;
            m
        });

        let income = harvest.tick_enemy(&mut b, &rules, &meta);
        assert_eq!(income, 4, "enemy must unload at own-side NAREFN");
        assert_eq!(
            harvest.miners.get(&10).and_then(|m| m.target_ref),
            None,
            "cargo cleared after own-side unload"
        );
        assert_eq!(b.credits(), 1000);
    }

    #[test]
    fn shared_cell_depletes_once_across_sides() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        // Both stand on the same stocked cell; sequential ticks share one reserve.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 8,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[4, 4, 3]]);

        harvest.tick(&mut b, &rules, &meta); // player takes 1 → 2 left
        let _ = harvest.tick_enemy(&mut b, &rules, &meta); // enemy takes 1 → 1 left
        harvest.tick(&mut b, &rules, &meta); // player takes last → depleted

        assert_eq!(harvest.depleted(), vec![[4, 4]]);
        assert!(!harvest.field.ore.contains_key(&(4, 4)));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(2));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(1));

        // Further enemy gather on empty cell must not invent stock.
        let _ = harvest.tick_enemy(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(1));
        assert_eq!(harvest.depleted(), vec![[4, 4]]);
    }

    #[test]
    fn with_gems_only_records_stocked_cells() {
        let h = Harvest::new(&[[1, 1, 10], [2, 2, 0], [3, 3, 5]]).with_gems(&[
            [1, 1],
            [2, 2],
            [9, 9],
            [3, 3],
        ]);
        assert!(h.field.gems.contains(&(1, 1)));
        assert!(h.field.gems.contains(&(3, 3)));
        assert!(!h.field.gems.contains(&(2, 2)));
        assert!(!h.field.gems.contains(&(9, 9)));
    }

    #[test]
    fn profiled_sparse_mixed_ore_uses_prices_and_cross_cell() {
        let rules = profile_rules("50");
        assert_eq!(rules.ore_value, 25);
        assert_eq!(rules.gem_value, 50);
        assert_eq!(
            rules.miner_profile("HARV"),
            Some(MinerProfile {
                storage: 2,
                teleporter: false,
                max_recall: 50,
            })
        );

        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        // Sparse mix: gem cell 40 credits, ore cell 30; storage 2 → leave after two loads.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[[4, 4, 40], [7, 7, 30]]).with_gems(&[[4, 4]]);

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(40));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(1));
        assert_eq!(harvest.depleted(), vec![[4, 4]]);
        // Not full after gem pad drains: chase the remaining ore cell, not dock yet.
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ore),
            Some((7, 7))
        );
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::MovingToOre)
        );

        // Rebuild standing on the ore cell; clear gather cooldown for the second portion.
        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 7,
                y: 7,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b2.set_campaign(true);
        if let Some(miner) = harvest.miners.get_mut(&1) {
            miner.last_x = 7;
            miner.last_y = 7;
            miner.last_gather_tick = None;
            miner.phase = Phase::Harvesting;
            miner.target_ore = Some((7, 7));
        }
        harvest.tick(&mut b2, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(65));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(2));
        assert!(harvest.miners.get(&1).unwrap().is_full());
        assert_eq!(harvest.field.ore.get(&(7, 7)).copied(), Some(5));
    }

    #[test]
    fn profiled_gather_respects_cooldown_and_unload_resets() {
        let rules = profile_rules("50");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        // Ore/miner far from GAREFN at (0,0) (4×3 pad + near=1) so full load
        // can be asserted before the same-tick dock/unload path runs.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[[8, 8, 100]]);

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(1));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));
        let stock_after = harvest.field.ore.get(&(8, 8)).copied();

        // Same tick / short gap: no second portion.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(1));
        assert_eq!(harvest.field.ore.get(&(8, 8)).copied(), stock_after);

        for _ in 0..(MOVE_PERIOD.saturating_sub(1)) {
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(
                harvest.miners.get(&1).map(|m| m.loads),
                Some(1),
                "must wait full MOVE_PERIOD"
            );
        }
        b.tick();
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(2));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(50));
        assert!(harvest.miners.get(&1).unwrap().is_full());

        // Fresh dock-adjacent battle: unload resets loads + gather cooldown.
        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b2.set_campaign(true);
        let before = b2.credits();
        if let Some(miner) = harvest.miners.get_mut(&1) {
            miner.last_x = 4;
            miner.last_y = 1;
            miner.phase = Phase::MovingToRefinery;
            miner.target_ref = Some((0, 0));
            miner.last_gather_tick = Some(99);
        }
        harvest.tick(&mut b2, &rules, &meta);
        assert_eq!(b2.credits(), before + 50);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(0));
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.last_gather_tick),
            None
        );
    }

    #[test]
    fn profiled_keeps_cargo_when_refinery_lost() {
        let rules = profile_rules("50");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");

        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 5,
            y: 5,
            hp: 100,
            kind: KIND_TANK,
        }];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                5,
                5,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 75;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before, "no warehouse → no grant");
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(75));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(2));
    }

    #[test]
    fn chrono_recall_distance_bounds_and_occupied_land() {
        let rules = profile_rules("5");
        assert_eq!(rules.miner_profile("CMIN").map(|p| p.max_recall), Some(5));
        assert!(rules.miner_profile("CMIN").unwrap().teleporter);

        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 3, "HARV");

        // GAREFN 4×3 at (2,2) → dock (5,3), land (6,3).
        let occupied = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
        ];
        let mut b = open_battle(occupied);
        b.set_campaign(true);
        b.set_worker(1, true);
        assert!(b.reserve_structure(2, 4, 3));

        let dock = docking_tile(2, 2, 4, 3);
        assert_eq!(dock, (5, 3));
        assert!(b.refinery_in_range(1, 2, 5));
        assert!(!b.refinery_in_range(1, 2, 4));

        // Occupied landing cell → recall fails; miner stays put this frame.
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                8,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 3,
                    teleporter: true,
                    max_recall: 5,
                }),
            );
            m.cargo = 25;
            m.loads = 1;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });
        harvest.tick(&mut b, &rules, &meta);
        let pos = b.units().iter().find(|u| u.id == 1).map(|u| (u.x, u.y));
        assert_eq!(pos, Some((8, 3)), "occupied land keeps normal drive path");

        // Free landing: rebuild without the blocker at (6,3).
        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b2.set_campaign(true);
        b2.set_worker(1, true);
        assert!(b2.reserve_structure(2, 4, 3));
        harvest.tick(&mut b2, &rules, &meta);
        let pos = b2.units().iter().find(|u| u.id == 1).map(|u| (u.x, u.y));
        assert_eq!(
            pos,
            Some((6, 3)),
            "recall lands right-outer of docking tile"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));

        // Next frame re-checks adjacency and unloads (no settle mid-travel).
        let before = b2.credits();
        harvest.tick(&mut b2, &rules, &meta);
        assert_eq!(b2.credits(), before + 25);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(0));
    }

    #[test]
    fn chrono_recall_rejects_too_far_and_too_near_and_disabled() {
        let rules_far = profile_rules("3");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 10,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        b.set_worker(1, true);
        assert!(b.reserve_structure(2, 4, 3));

        let dock = docking_tile(2, 2, 4, 3);
        assert!(chebyshev(10, 3, dock.0, dock.1) > 3);

        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                10,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 3,
                    teleporter: true,
                    max_recall: 3,
                }),
            );
            m.cargo = 10;
            m.loads = 1;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });
        harvest.tick(&mut b, &rules_far, &meta);
        assert_eq!(
            b.units().iter().find(|u| u.id == 1).map(|u| (u.x, u.y)),
            Some((10, 3)),
            "over max_recall must not teleport"
        );

        // Dist == 1: already near dock edge → unload path, never chrono.
        let mut b_near = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b_near.set_campaign(true);
        assert!(b_near.reserve_structure(2, 4, 3));
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 3,
                    teleporter: true,
                    max_recall: 50,
                }),
            );
            m.cargo = 10;
            m.loads = 1;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });
        let before = b_near.credits();
        harvest.tick(&mut b_near, &rules_far, &meta);
        assert_eq!(
            b_near.credits(),
            before + 10,
            "adjacent unloads without recall"
        );
        assert_eq!(
            b_near
                .units()
                .iter()
                .find(|u| u.id == 1)
                .map(|u| (u.x, u.y)),
            Some((6, 3))
        );

        // max_recall = 0 disables chrono even when teleporter is on.
        let rules_off = profile_rules("0");
        assert_eq!(
            rules_off.miner_profile("CMIN").map(|p| p.max_recall),
            Some(0)
        );
        let mut b_off = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 9,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b_off.set_campaign(true);
        b_off.set_worker(1, true);
        assert!(b_off.reserve_structure(2, 4, 3));
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                9,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 3,
                    teleporter: true,
                    max_recall: 0,
                }),
            );
            m.cargo = 5;
            m.loads = 1;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });
        harvest.tick(&mut b_off, &rules_off, &meta);
        assert_eq!(
            b_off.units().iter().find(|u| u.id == 1).map(|u| (u.x, u.y)),
            Some((9, 3)),
            "ChronoHarvTooFarDistance=0 disables recall"
        );
    }

    #[test]
    fn no_profile_still_gathers_one_unit_per_tick() {
        let rules = test_rules();
        assert!(rules.miner_profile("HARV").is_none());
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[3, 3, 3]]);
        harvest.tick(&mut b, &rules, &meta);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(2));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(0));
        assert_eq!(harvest.miners.get(&1).and_then(|m| m.profile), None);
    }

    /// Side 1 and side 4 each unload once into their own income slots (not side-1 only).
    #[test]
    fn tick_opponents_unloads_multi_side_income() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");
        insert_meta(&mut meta, 20, "HARV");
        insert_meta(&mut meta, 21, "NAREFN");

        // Side-1 NAREFN at (2,8); side-4 NAREFN at (2,2). Park each miner at the dock edge.
        const SIDE_CPU_B: u8 = 4;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 20,
                side: SIDE_CPU_B,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 21,
                side: SIDE_CPU_B,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0), (SIDE_CPU_B, 0),]));
        let credits_before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 9, 0, SIDE_ENEMY, None);
            m.cargo = 5;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 8));
            m
        });
        harvest.miners.insert(20, {
            let mut m = Miner::new(6, 3, 0, SIDE_CPU_B, None);
            m.cargo = 8;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            m
        });

        let mut income = [0u32; 256];
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(income[usize::from(SIDE_ENEMY)], 5);
        assert_eq!(income[usize::from(SIDE_CPU_B)], 8);
        assert_eq!(income[usize::from(SIDE_PLAYER)], 0);
        assert_eq!(
            b.credits(),
            credits_before,
            "computer unload must not grant"
        );
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&20).map(|m| m.cargo), Some(0));
        assert!(
            !harvest.miners.contains_key(&1),
            "tick_opponents must not register player miners"
        );
    }

    /// Each computer docks only its own-side refinery; foreign pads are ignored.
    #[test]
    fn tick_opponents_returns_to_own_side_refinery() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");
        insert_meta(&mut meta, 20, "HARV");
        insert_meta(&mut meta, 21, "NAREFN");

        const SIDE_CPU_B: u8 = 4;
        // Closer foreign pads must not steal unload: side-1 near side-4 pad, and vice versa.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 5,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 20,
                side: SIDE_CPU_B,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 21,
                side: SIDE_CPU_B,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0), (SIDE_CPU_B, 0),]));
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 3, 0, SIDE_ENEMY, None);
            m.cargo = 4;
            m.phase = Phase::Idle;
            m
        });
        harvest.miners.insert(20, {
            let mut m = Miner::new(6, 9, 0, SIDE_CPU_B, None);
            m.cargo = 6;
            m.phase = Phase::Idle;
            m
        });

        let mut income = [0u32; 256];
        // Far from own pad: idle+cargo should lock onto own-side refinery, not the nearer foreign one.
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(
            harvest.miners.get(&10).and_then(|m| m.target_ref),
            Some((2, 8)),
            "side-1 must target own NAREFN, not nearer side-4 pad"
        );
        assert_eq!(
            harvest.miners.get(&20).and_then(|m| m.target_ref),
            Some((2, 2)),
            "side-4 must target own NAREFN, not nearer side-1 pad"
        );
        assert_eq!(income[usize::from(SIDE_ENEMY)], 0);
        assert_eq!(income[usize::from(SIDE_CPU_B)], 0);
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(4));
        assert_eq!(harvest.miners.get(&20).map(|m| m.cargo), Some(6));
    }

    /// Side transfer keeps cargo, clears dock/ore, and unloads only once under the new owner.
    #[test]
    fn side_transfer_keeps_cargo_clears_dock_unloads_once() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        let mut units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let credits_before = 1000u32;
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 9, 0, SIDE_ENEMY, None);
            m.cargo = 7;
            m.loads = 0;
            m.phase = Phase::Unloading;
            m.target_ref = Some((2, 8));
            m.target_ore = Some((5, 5));
            m
        });

        // Capture → player: leave Unloading without dumping; cargo kept; old dock dropped.
        units.iter_mut().find(|u| u.id == 10).unwrap().side = SIDE_PLAYER;
        let mut b = open_battle(units.clone());
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&10).map(|m| m.side), Some(SIDE_PLAYER));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(7));
        assert_ne!(
            harvest.miners.get(&10).and_then(|m| m.target_ref),
            Some((2, 8)),
            "previous owner's dock must not survive transfer"
        );
        assert_eq!(harvest.miners.get(&10).and_then(|m| m.target_ore), None);
        assert_eq!(
            b.credits(),
            credits_before,
            "must not unload into void mid-transfer"
        );

        // Release back to computer while still adjacent to the enemy pad: one unload only.
        units.iter_mut().find(|u| u.id == 10).unwrap().side = SIDE_ENEMY;
        let mut b = open_battle(units);
        if let Some(miner) = harvest.miners.get_mut(&10) {
            miner.phase = Phase::MovingToRefinery;
            miner.target_ref = Some((2, 8));
        }
        let mut income = [0u32; 256];
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(income[usize::from(SIDE_ENEMY)], 7);
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(0));
        assert_eq!(b.credits(), credits_before);

        // Second pass must not invent another unload.
        let mut income2 = [0u32; 256];
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income2);
        assert_eq!(income2[usize::from(SIDE_ENEMY)], 0);
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(0));
    }

    /// One tick_opponents pass advances every computer miner once (shared ore, stable ids).
    #[test]
    fn tick_opponents_advances_each_computer_miner_once() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");
        insert_meta(&mut meta, 20, "HARV");
        insert_meta(&mut meta, 21, "NAREFN");

        const SIDE_CPU_B: u8 = 4;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 8,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 20,
                side: SIDE_CPU_B,
                x: 6,
                y: 6,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 21,
                side: SIDE_CPU_B,
                x: 8,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0), (SIDE_CPU_B, 0),]));
        let mut harvest = Harvest::new(&[[4, 4, 3], [6, 6, 3]]);
        let mut income = [0u32; 256];
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(1));
        assert_eq!(harvest.miners.get(&20).map(|m| m.cargo), Some(1));
        assert_eq!(harvest.field.ore.get(&(4, 4)).copied(), Some(2));
        assert_eq!(harvest.field.ore.get(&(6, 6)).copied(), Some(2));
        // Player path still independent.
        harvest.tick(&mut b, &rules, &meta);
        assert!(
            !harvest.miners.contains_key(&1) || harvest.miners.get(&1).map(|m| m.cargo) == Some(0),
            "no player harvester on ore in this fixture"
        );
        assert_eq!(
            harvest.miners.get(&10).map(|m| m.cargo),
            Some(1),
            "player tick must not re-drive computer miners"
        );
    }

    /// Binary-search reconcile: transfer keeps cargo, clears dock/ore; peer miner untouched.
    #[test]
    fn reconcile_sides_binary_keeps_cargo_and_clears_targets() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 20, "HARV");

        // Non-prefix ids; no same-side pad on the post-transfer frame so cargo
        // cannot dump to 0 via a same-tick redock after reconcile.
        let mut units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 20,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
        ];
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(10, {
            let mut m = Miner::new(4, 4, 0, SIDE_ENEMY, None);
            m.cargo = 11;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 8));
            m.target_ore = Some((5, 5));
            m.skip_ore = Some((6, 6));
            m
        });
        harvest.miners.insert(20, {
            let mut m = Miner::new(8, 8, 0, SIDE_ENEMY, None);
            m.cargo = 3;
            m.phase = Phase::Harvesting;
            m.target_ore = Some((8, 8));
            m
        });

        // Real living-unit owner flip via a new reachable frame + enabled seats.
        units.iter_mut().find(|u| u.id == 10).unwrap().side = SIDE_PLAYER;
        let mut b = open_battle(units);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&10).map(|m| m.side), Some(SIDE_PLAYER));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(11));
        assert_eq!(harvest.miners.get(&10).and_then(|m| m.target_ref), None);
        assert_eq!(harvest.miners.get(&10).and_then(|m| m.target_ore), None);
        assert_eq!(harvest.miners.get(&10).and_then(|m| m.skip_ore), None);
        assert_eq!(harvest.miners.get(&10).map(|m| m.phase), Some(Phase::Idle));
        // Unchanged peer: same side, cargo and ore target kept.
        assert_eq!(harvest.miners.get(&20).map(|m| m.side), Some(SIDE_ENEMY));
        assert_eq!(harvest.miners.get(&20).map(|m| m.cargo), Some(3));
        assert_eq!(
            harvest.miners.get(&20).and_then(|m| m.target_ore),
            Some((8, 8))
        );
    }

    /// Binary-search reap: missing id and zero-hp hull leave the miner map.
    #[test]
    fn reap_dead_binary_drops_missing_and_zero_hp() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 0,
                kind: KIND_TANK,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest
            .miners
            .insert(1, Miner::new(0, 0, 0, SIDE_PLAYER, None));
        harvest
            .miners
            .insert(5, Miner::new(2, 0, 0, SIDE_PLAYER, None));
        harvest
            .miners
            .insert(99, Miner::new(3, 3, 0, SIDE_PLAYER, None));

        harvest.tick(&mut b, &rules, &meta);
        assert!(harvest.miners.contains_key(&1), "living miner stays");
        assert!(!harvest.miners.contains_key(&5), "zero-hp miner reaped");
        assert!(!harvest.miners.contains_key(&99), "missing id reaped");
    }

    #[test]
    fn harvest_search_visit_is_idempotent_and_waits_after_arrival() {
        let rules = map_ore_rules("8");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 3,
            y: 4,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        let mut h = Harvest::new(&[]);
        h.set_map_ore(&[[4, 4, 3, 20]]);
        h.bind_player_miners(&mut b, &rules, &meta, &[]);
        h.gather_at(&mut b, &[1], 4, 4, 0);
        let departing = MinerStep {
            id: 1,
            tick: 1,
            side: SIDE_PLAYER,
            pos: (3, 4),
        };
        h.visit_harvest(&mut b, &rules, departing);
        let WorkClock::Search(due) = h.miners[&1].clock else {
            panic!("missing visit")
        };
        let base = rules.general.harvest_ticks + 1;
        assert!((base..=base + 2).contains(&due));
        assert!(h.order_target(1).is_some());
        let waiting = MinerStep {
            tick: due - 1,
            pos: (4, 4),
            ..departing
        };
        h.visit_harvest(&mut b, &rules, waiting);
        assert!(!h.drive_to_ore(&mut b, &rules, waiting));
        assert_eq!(h.miners[&1].clock, WorkClock::Search(due));
        assert_eq!(h.miners[&1].phase, Phase::AtOre);
        assert_eq!(h.miners[&1].target_ore, Some(waiting.pos));
        assert!(h.order_target(1).is_none());
        assert!(h.presentation(1, waiting.tick).unwrap().gathering.is_none());
        let ready = MinerStep {
            tick: due,
            ..waiting
        };
        assert!(h.drive_to_ore(&mut b, &rules, ready));
        assert_eq!(h.miners[&1].clock, WorkClock::Cutting(due + cut_period(2)));
        assert_eq!(h.presentation(1, due).unwrap().gathering, Some(0));
    }

    #[test]
    fn a_search_due_on_the_arrival_stride_still_observes_the_drive() {
        let rules = map_ore_rules("8");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 3,
            y: 4,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        assert!(b.configure_motion(1, 8));
        let mut h = Harvest::new(&[]);
        h.set_map_ore(&[[4, 4, 3, 20]]);
        h.bind_player_miners(&mut b, &rules, &meta, &[]);
        b.move_to(&[1], 4, 4);
        h.gather_at(&mut b, &[1], 4, 4, 0);
        b.tick();
        assert!(b.worker_in_transit(1));
        // Put the deadline exactly on the step that reaches the cell center.
        for _ in 0..=b.stride_ticks(1) {
            h.miners.get_mut(&1).unwrap().clock = WorkClock::Search(b.tick_count() + 1);
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            b.tick();
            if !b.worker_in_transit(1) {
                break;
            }
        }
        assert!(!b.worker_in_transit(1));
        h.visit_missions(&mut b, &rules, &meta);
        let step = MinerStep {
            id: 1,
            tick: b.tick_count(),
            side: SIDE_PLAYER,
            pos: (4, 4),
        };
        assert!(!h.drive_to_ore(&mut b, &rules, step));
        assert!(matches!(h.miners[&1].clock,
            WorkClock::Search(due) if due >= step.tick + rules.general.harvest_ticks));
        assert_eq!(h.miners[&1].phase, Phase::AtOre);
    }

    #[test]
    fn cutter_starts_at_two_ticks_per_stage_then_uses_the_configured_rate() {
        let mut rules = map_ore_rules("8");
        rules.general.harvester_load_rate = 3;
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 4,
            y: 4,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.set_campaign(true);
        let mut h = Harvest::new(&[]);
        h.set_map_ore(&[[4, 4, 3, 20]]);
        for tick in 0..=47 {
            h.tick(&mut b, &rules, &meta);
            let expected = match tick {
                0..=18 => 0,
                19..=46 => 20,
                _ => 40,
            };
            assert_eq!(h.miners[&1].cargo, expected, "tick {tick}");
            b.tick();
        }
    }

    #[test]
    fn automatic_contact_uses_the_worker_type_and_stages_before_movement() {
        for (kind, normal, chrono, stage) in [
            ("CMIN", 1, "5", false),
            ("CMIN", 30, "4", true),
            ("HARV", 4, "30", true),
            ("HARV", 5, "1", false),
        ] {
            let mut rules = profile_rules(chrono);
            rules.harvester_too_far = normal;
            let mut meta = HashMap::new();
            insert_meta(&mut meta, 1, kind);
            insert_meta(&mut meta, 2, "GAREFN");
            // Distance to the centre is sqrt(4^2 + 0.5^2) cells. The berth
            // and the vehicle differ by only four cells along the longer axis.
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 4,
                    y: 7,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(true);
            assert!(b.reserve_structure(2, 4, 3));
            assert!(b.set_refinery_dock(2));
            let mut h = Harvest::new(&[]);
            h.prepare(&mut b, &rules, &meta, Pass::Player);
            let m = h.miners.get_mut(&1).unwrap();
            m.add_portion(ResourceKind::Ore, 25);
            m.clock = WorkClock::Cutting(0);
            m.finish_cut(0);
            h.dispatch_harvest_routes(&mut b, &rules, &meta);
            assert_eq!(b.worker_move_active(1, false), stage);
            assert!(h.docks.holders.is_empty());
            b.tick();
            h.visit_missions(&mut b, &rules, &meta);
            let clock = h.miners[&1].clock;
            if stage {
                assert!(matches!(clock, WorkClock::SeekingBerth(due) if due > 1));
                h.interrupt_ordered(&[1], b.tick_count());
                assert_eq!(h.miners[&1].phase, Phase::Interrupted);
                assert_eq!(h.miners[&1].target_ref, None);
            } else {
                assert!(matches!(clock, WorkClock::Returning(due) if due > 1));
            }
        }
    }

    #[test]
    fn truck_starts_enter_before_drive_and_uses_one_mission_timer() {
        let mut rules = profile_rules("1");
        rules.harvester_too_far = 5;
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 7,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 4, 3));
        assert!(b.set_refinery_dock(2));
        let mut h = Harvest::new(&[]);
        h.prepare(&mut b, &rules, &meta, Pass::Player);
        let m = h.miners.get_mut(&1).unwrap();
        m.add_portion(ResourceKind::Ore, 25);
        m.finish_cut(0);
        m.clock = WorkClock::Returning(2);
        h.dispatch_harvest_routes(&mut b, &rules, &meta);
        assert!(!b.worker_move_active(1, false));
        b.tick();
        h.visit_missions(&mut b, &rules, &meta);
        assert!(h.docks.try_reserve((2, 2), 9));
        h.dispatch_harvest_routes(&mut b, &rules, &meta);
        assert!(!b.worker_move_active(1, false));
        assert_eq!(h.miners[&1].clock, WorkClock::Returning(2));
        h.docks.release_for(9);
        h.dispatch_harvest_routes(&mut b, &rules, &meta);
        assert_eq!(h.miners[&1].phase, Phase::MovingToRefinery);
        assert_eq!(h.miners[&1].clock, WorkClock::Entering(2));
        assert_eq!(h.docks.holders.get(&(2, 2)), Some(&1));
        assert!(b.worker_move_active(1, false));
        b.tick();
        h.visit_missions(&mut b, &rules, &meta);
        let clock = h.miners[&1].clock;
        assert!(matches!(clock, WorkClock::Entering(due)
            if due >= 2 + rules.general.enter_ticks && due <= 4 + rules.general.enter_ticks));
        h.visit_missions(&mut b, &rules, &meta);
        h.tick_miner(&mut b, &rules, &meta, 1, 2);
        assert_eq!(h.miners[&1].clock, clock);
        h.interrupt_ordered(&[1], 2);
        assert_eq!(h.miners[&1].phase, Phase::Interrupted);
        assert!(h.docks.holders.is_empty());
    }

    #[test]
    fn automatic_recall_visits_enter_once_before_the_economy_pass() {
        let rules = profile_rules("12");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 4, 3));
        assert!(b.set_refinery_dock(2));
        let mut h = Harvest::new(&[]);
        h.prepare(&mut b, &rules, &meta, Pass::Player);
        let m = h.miners.get_mut(&1).unwrap();
        m.add_portion(ResourceKind::Ore, 25);
        m.finish_cut(0);
        m.clock = WorkClock::Returning(1);
        h.visit_missions(&mut b, &rules, &meta);
        assert_eq!(h.miners[&1].clock, WorkClock::Returning(1));
        b.tick();
        assert!(h.docks.try_reserve((2, 2), 9));
        h.visit_missions(&mut b, &rules, &meta);
        assert_eq!(h.miners[&1].clock, WorkClock::Returning(1));
        h.docks.release_for(9);
        h.visit_missions(&mut b, &rules, &meta);
        let WorkClock::EnterVisit {
            started: 1,
            due,
            finishing: false,
        } = h.miners[&1].clock
        else {
            panic!("available dock must start Enter before house decisions")
        };
        assert!(h.docks.held_by_other((2, 2), 9));
        assert_eq!((b.units()[0].x, b.units()[0].y), (8, 3));
        h.tick(&mut b, &rules, &meta);
        assert_eq!((b.units()[0].x, b.units()[0].y), (5, 3));
        assert_eq!(h.miners[&1].clock, WorkClock::Entering(due));
        assert_eq!(h.miners[&1].cargo, 25);
    }

    #[test]
    fn explicit_recall_observes_the_end_of_an_existing_stride_before_entering() {
        let rules = profile_rules("12");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        for moving in [false, true] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 8,
                    y: 3,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(true);
            let mut spec = crate::battle::techno_to_spec(rules.get("CMIN").unwrap());
            spec.speed = 7;
            assert!(b.configure(1, spec));
            assert!(b.configure_motion(1, 65));
            assert!(b.configure_locomotor(1, rera21_sim::battle::LocomotorKind::Drive));
            assert!(b.configure_drive_accel(1, false, 30));
            assert!(b.reserve_structure(2, 4, 3));
            assert!(b.set_refinery_dock(2));
            let mut h = Harvest::new(&[]);
            h.bind_player_miners(&mut b, &rules, &meta, &[]);
            if moving {
                b.move_to(&[1], 9, 3);
                b.tick();
                assert!(b.worker_in_transit(1));
            }
            let issued = b.tick_count();
            h.dock_at(&mut b, &rules, &meta, &[(1, 2)], issued);
            for _ in 0..=b.stride_ticks(1) {
                if !b.worker_in_transit(1) {
                    break;
                }
                b.tick();
                h.visit_missions(&mut b, &rules, &meta);
                assert!(matches!(h.miners[&1].clock,
                    WorkClock::EnterVisit { started, due, finishing: true }
                    if started == b.tick_count() && due > started));
                h.tick(&mut b, &rules, &meta);
                assert_eq!((b.units()[0].x, b.units()[0].y), (9, 3));
                assert_eq!(h.miners[&1].phase, Phase::MovingToRefinery);
            }
            assert!(!b.worker_in_transit(1));
            b.tick();
            h.tick(&mut b, &rules, &meta);
            assert_eq!((b.units()[0].x, b.units()[0].y), (5, 3));
            assert!(matches!(h.miners[&1].clock, WorkClock::Entering(_)));
        }
    }

    #[test]
    fn empty_return_visits_precede_settlement_and_can_be_cancelled() {
        let mut rules = profile_rules("12");
        rules.general.enter_ticks = 4;
        rules.general.unload_ticks = 7;
        rules.general.harvester_dump_ticks = 3;
        rules.general.harvest_ticks = 11;
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        for cancel in [false, true] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 8,
                    y: 3,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(true);
            assert!(b.configure_body_turn(1, 225));
            assert!(b.seed_body_yaw(1, 64));
            assert!(b.reserve_structure(2, 4, 3));
            assert!(b.set_refinery_dock(2));
            let mut h = Harvest::new(&[]);
            h.bind_player_miners(&mut b, &rules, &meta, &[]);
            h.dock_at(&mut b, &rules, &meta, &[(1, 2)], 0);
            let credits = b.credits();
            let advance = |h: &mut Harvest, b: &mut Battle| {
                b.tick();
                h.visit_missions(b, &rules, &meta);
                let clock = h.miners[&1].clock;
                h.tick(b, &rules, &meta);
                assert_eq!(b.credits(), credits);
                clock
            };
            let WorkClock::EnterVisit {
                due,
                finishing: false,
                ..
            } = advance(&mut h, &mut b)
            else {
                panic!("recall must open Enter")
            };
            assert_eq!(h.miners[&1].clock, WorkClock::Entering(due));
            for _ in 2..due {
                assert_eq!(advance(&mut h, &mut b), WorkClock::Entering(due));
            }
            assert!(matches!(advance(&mut h, &mut b),
                WorkClock::EnterVisit { started, .. } if started == due));
            assert_eq!(h.miners[&1].clock, WorkClock::StartUnload(due + 1));
            if cancel {
                h.interrupt(&[1], b.tick_count());
                assert_eq!(advance(&mut h, &mut b), WorkClock::Ready);
                assert_eq!(h.miners[&1].phase, Phase::Interrupted);
                assert!(h.docks.forced_pad(1).is_none());
                continue;
            }
            let WorkClock::Dumping(end) = advance(&mut h, &mut b) else {
                panic!("Unload begins one turn after Enter")
            };
            assert!((7..=9).contains(&(end - b.tick_count())));
            while b.tick_count() < end {
                assert_eq!(advance(&mut h, &mut b), WorkClock::Dumping(end));
            }
            assert_eq!(h.miners[&1].phase, Phase::Unloading);
            b.tick();
            h.visit_missions(&mut b, &rules, &meta);
            let WorkClock::Restart(next) = h.miners[&1].clock else {
                panic!("empty stage must schedule Harvest")
            };
            assert!((11..=13).contains(&(next - b.tick_count())));
            assert!(h.docks.forced_pad(1).is_some());
            h.tick(&mut b, &rules, &meta);
            assert!(h.docks.forced_pad(1).is_none());
            assert_eq!(h.miners[&1].phase, Phase::Idle);
            assert_eq!(h.miners[&1].clock, WorkClock::Restart(next));
        }
    }

    #[test]
    fn recalled_worker_turns_on_enter_and_waits_for_the_next_alignment_check() {
        let mut rules = profile_rules("12");
        rules.general.enter_ticks = 15;
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        for (heading, aligned) in [(32, false), (64, true)] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 8,
                    y: 3,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(true);
            b.set_worker(1, true);
            assert!(b.configure_body_turn(1, 225));
            assert!(b.seed_body_yaw(1, heading));
            let initial = b.body_yaw32(1);
            assert!(b.reserve_structure(2, 4, 3));
            assert!(b.set_refinery_dock(2));
            let mut h = Harvest::new(&[]);
            let mut m = Miner::new(8, 3, 0, SIDE_PLAYER, rules.miner_profile("CMIN"));
            m.add_portion(ResourceKind::Gem, 50);
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            h.miners.insert(1, m);
            h.tick(&mut b, &rules, &meta);
            let WorkClock::Entering(first) = h.miners[&1].clock else {
                panic!("recall must schedule Enter");
            };
            for _ in 1..first {
                b.tick();
                h.tick(&mut b, &rules, &meta);
                assert_eq!(b.body_yaw32(1), initial);
                assert!(b.body_turn_idle(1));
                assert_eq!(h.miners[&1].phase, Phase::Docking);
            }
            b.tick();
            h.tick(&mut b, &rules, &meta);
            if !aligned {
                let WorkClock::Entering(next) = h.miners[&1].clock else {
                    panic!("turn must keep the berth reserved");
                };
                assert!(next > first);
                assert!(!b.body_turn_idle(1));
                for _ in first..next {
                    assert_eq!(h.miners[&1].phase, Phase::Docking);
                    b.tick();
                    h.tick(&mut b, &rules, &meta);
                }
            }
            assert_eq!(h.miners[&1].phase, Phase::Unloading);
        }
    }

    #[test]
    fn exhausted_field_does_not_park_an_empty_truck_on_a_busy_berth() {
        let rules = profile_rules("12");
        let meta = HashMap::from([
            meta_entry(1, "CMIN"),
            meta_entry(2, "GAREFN"),
            meta_entry(3, "CMIN"),
        ]);
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 8,
                y: 6,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 11,
                y: 11,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        assert!(b.reserve_structure(2, 4, 3));
        assert!(b.set_refinery_access(2, true));
        let mut h = Harvest::default();
        let before = b.credits();
        for (id, y) in [(1, 3), (3, 6)] {
            let mut m = Miner::new(8, y, 0, SIDE_PLAYER, rules.miner_profile("CMIN"));
            m.add_portion(ResourceKind::Gem, 50);
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((2, 2));
            h.miners.insert(id, m);
        }
        for _ in 0..600 {
            h.tick(&mut b, &rules, &meta);
            b.tick();
        }
        assert_eq!(b.credits(), before + 100);
        assert!(h.miners[&1].is_empty() && h.miners[&3].is_empty());
        assert!(h.docks.holders.is_empty());
        // The last truck has no waiting peer and should stay put.
        let last = b.units().iter().find(|u| u.id == 3).unwrap();
        assert_eq!((last.x, last.y), docking_tile(2, 2, 4, 3));
    }

    #[test]
    fn berth_settles_on_the_dump_stage_and_releases_after_the_empty_stage() {
        let mut rules = profile_rules("12");
        rules.general.harvester_dump_ticks = 22;
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 4, 3));
        assert!(b.set_refinery_dock(2));
        let before = b.credits();
        let mut h = Harvest::new(&[]);
        let mut m = Miner::new(8, 3, 0, SIDE_PLAYER, rules.miner_profile("CMIN"));
        m.add_portion(ResourceKind::Gem, 50);
        m.phase = Phase::MovingToRefinery;
        m.target_ref = Some((2, 2));
        h.miners.insert(1, m);
        let mut start = None;
        let mut paid = None;
        let mut released = None;
        for tick in 0..300 {
            h.tick(&mut b, &rules, &meta);
            if h.miners[&1].phase == Phase::Unloading {
                start.get_or_insert(tick);
            } else if start.is_some() {
                released = Some(tick);
                break;
            }
            if b.credits() > before {
                paid.get_or_insert(tick);
                assert_eq!(b.credits(), before + 50);
            }
            b.tick();
        }
        assert_eq!(paid.unwrap() - start.unwrap(), 24);
        assert_eq!(released.unwrap() - paid.unwrap(), 23);
        assert!(matches!(h.miners[&1].clock, WorkClock::Restart(_)));
    }

    #[test]
    fn map_ore_data3_frames_and_cargo_sixty() {
        let rules = map_ore_rules("4");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[5, 5, 3, 20]]);
        assert_eq!(harvest.field.ore.get(&(5, 5)).copied(), Some(4));
        assert_eq!(harvest.field.map_prices.get(&(5, 5)).copied(), Some(20));

        let mut frames = Vec::new();
        let mut gather_at = Vec::new();
        let mut guard = 0u32;
        while frames.len() < 4 && guard < 200 {
            guard += 1;
            let before = frames.len();
            harvest.tick(&mut b, &rules, &meta);
            harvest.drain_ore_updates(|x, y, frame| {
                assert_eq!((x, y), (5, 5));
                frames.push(frame);
            });
            if frames.len() > before {
                gather_at.push(b.tick_count());
                // Same battle tick must not take a second shovel.
                let cargo_after = harvest.miners.get(&1).map(|m| m.cargo);
                harvest.tick(&mut b, &rules, &meta);
                assert_eq!(
                    harvest.miners.get(&1).map(|m| m.cargo),
                    cargo_after,
                    "same tick must not gather twice"
                );
                let mut extra = 0;
                harvest.drain_ore_updates(|_, _, _| extra += 1);
                assert_eq!(extra, 0, "same tick must not emit a second frame");
            }
            b.tick();
        }

        assert_eq!(frames, vec![Some(2), Some(1), Some(0), None]);
        assert_eq!(gather_at, [19, 38, 57, 76]);
        for w in gather_at.windows(2) {
            assert_eq!(
                w[1].saturating_sub(w[0]),
                cut_period(2),
                "gather ticks {gather_at:?}"
            );
        }
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(60));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(3));
        assert!(!harvest.field.ore.contains_key(&(5, 5)));
        assert!(!harvest.field.map_prices.contains_key(&(5, 5)));
    }

    /// data=0: single clear action, no load / no credit.
    #[test]
    fn map_ore_initial_zero_clears_without_load() {
        let rules = map_ore_rules("4");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[4, 4, 0, 20]]);
        assert_eq!(harvest.field.ore.get(&(4, 4)).copied(), Some(1));

        for _ in 0..19 {
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].cargo, 0, "cut still in progress");
            assert!(harvest.field.dirty.is_empty());
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        let mut updates = Vec::new();
        harvest.drain_ore_updates(|x, y, frame| updates.push((x, y, frame)));
        assert_eq!(updates, vec![(4, 4, None)]);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(0));
        assert!(!harvest.field.ore.contains_key(&(4, 4)));
    }

    /// Non-profiled path also skips cargo on the final clear.
    #[test]
    fn map_ore_non_profiled_clear_adds_no_cargo() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[3, 3, 0, 15]]);

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        let mut cleared = false;
        harvest.drain_ore_updates(|_, _, frame| {
            assert!(frame.is_none());
            cleared = true;
        });
        assert!(cleared);
    }

    /// Dirty queue preserves gather order across cells; drain empties it.
    #[test]
    fn map_ore_drain_preserves_order_then_clears() {
        let rules = map_ore_rules("8");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[2, 2, 1, 10], [6, 6, 1, 10]]);

        for _ in 0..19 {
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].cargo, 0, "cut still in progress");
            assert!(harvest.field.dirty.is_empty());
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        let mut first = Vec::new();
        harvest.drain_ore_updates(|x, y, frame| first.push((x, y, frame)));
        assert_eq!(first, vec![(2, 2, Some(0))]);
        let first_tick = b.tick_count();

        // A new complete cutting cycle clears the exhausted overlay.
        let mut second = Vec::new();
        let mut guard = 0u32;
        while second.is_empty() && guard < 64 {
            guard += 1;
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            harvest.drain_ore_updates(|x, y, frame| second.push((x, y, frame)));
        }
        assert_eq!(second, vec![(2, 2, None)]);
        assert_eq!(b.tick_count().saturating_sub(first_tick), cut_period(2));

        // Empty drain after publish.
        let mut third = 0;
        harvest.drain_ore_updates(|_, _, _| third += 1);
        assert_eq!(third, 0);
    }

    /// Player and computer share one map-ore layer.
    #[test]
    fn map_ore_shared_between_player_and_enemy() {
        let rules = map_ore_rules("4");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 12, "NAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 12,
                side: SIDE_ENEMY,
                x: 10,
                y: 10,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[5, 5, 3, 20]]);

        let mut income = [0u32; 256];
        for _ in 0..19 {
            harvest.tick(&mut b, &rules, &meta);
            harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
            assert_eq!(harvest.miners[&10].cargo, 0);
            assert_eq!(harvest.miners[&1].cargo, 0, "cut still in progress");
            assert!(harvest.field.dirty.is_empty());
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.field.ore.get(&(5, 5)).copied(), Some(3));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(20));

        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(harvest.field.ore.get(&(5, 5)).copied(), Some(2));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(20));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(20));
    }

    /// Gathering map ore must not grant ledger credits early.
    #[test]
    fn map_ore_gather_does_not_grant_early() {
        let rules = map_ore_rules("4");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[8, 8, 2, 25]]);

        for _ in 0..19 {
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(harvest.miners[&1].cargo, 0, "cut still in progress");
            assert!(harvest.field.dirty.is_empty());
            b.tick();
        }
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));
        let first_tick = b.tick_count();

        // Same tick: no second load / no ledger grant.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));

        for _ in 0..(cut_period(2).saturating_sub(1)) {
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(
                harvest.miners.get(&1).map(|m| m.cargo),
                Some(25),
                "must wait full map gather gap"
            );
            assert_eq!(b.credits(), before);
        }
        b.tick();
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.tick_count().saturating_sub(first_tick), cut_period(2));
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(50));
    }

    /// Under-construction (buildup) pads are not ready docks until buildup ends.
    #[test]
    fn buildup_refinery_not_ready_until_complete() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 5,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        assert!(b.begin_buildup(2, 40));
        assert!(b.buildup(2).is_some());

        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(5, 3, 0, SIDE_PLAYER, None);
            m.cargo = 9;
            m.phase = Phase::Idle;
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ref),
            None,
            "buildup pad must not be selected"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(9));
        assert_eq!(b.credits(), 1000);

        // Clear buildup → Ready; drop scan throttle so idle re-finds immediately.
        assert!(b.begin_buildup(2, 0));
        assert!(b.buildup(2).is_none());
        if let Some(miner) = harvest.miners.get_mut(&1) {
            miner.last_scan_tick = None;
        }
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ref),
            Some((0, 0)),
            "ready pad must become selectable"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(9));
    }

    /// Half-full capture with ore nearby: deliver to new owner's dock, not resume gather.
    #[test]
    fn half_load_owner_change_prefers_return_over_nearby_ore() {
        let rules = profile_rules("50");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        let mut units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut harvest = Harvest::new(&[[6, 3, 40], [7, 3, 40]]);
        let profile = rules.miner_profile("HARV");
        harvest.miners.insert(10, {
            let mut m = Miner::new(6, 3, 0, SIDE_ENEMY, profile);
            m.cargo = 25;
            m.loads = 1;
            m.phase = Phase::Harvesting;
            m.target_ore = Some((6, 3));
            m.target_ref = Some((8, 8));
            m
        });

        // Capture → player: clear old dock/ore; half load must return, not chase ore.
        units.iter_mut().find(|u| u.id == 10).unwrap().side = SIDE_PLAYER;
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&10).map(|m| m.side), Some(SIDE_PLAYER));
        assert_eq!(harvest.miners.get(&10).map(|m| m.cargo), Some(25));
        assert_eq!(harvest.miners.get(&10).map(|m| m.loads), Some(1));
        assert!(
            harvest.miners.get(&10).map(|m| m.prefer_return) == Some(true),
            "captured cargo must prefer return"
        );
        assert_eq!(
            harvest.miners.get(&10).and_then(|m| m.target_ore),
            None,
            "must not keep / re-lock ore while delivering captured cargo"
        );
        assert_ne!(
            harvest.miners.get(&10).and_then(|m| m.target_ref),
            Some((8, 8)),
            "old owner's pad must be cleared"
        );
        assert_eq!(
            harvest.miners.get(&10).and_then(|m| m.target_ref),
            Some((0, 0)),
            "must lock new owner's ready GAREFN"
        );
        assert_eq!(
            harvest.miners.get(&10).map(|m| m.phase),
            Some(Phase::MovingToRefinery)
        );
        assert_eq!(b.credits(), before, "must not credit anyone mid-transfer");
    }

    /// Destroyed primary pad is replaced by another same-owner ready refinery.
    #[test]
    fn multi_refinery_replaces_destroyed_target() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 3, "GAREFN");

        let mut units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 5,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 6,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(5, 1, 0, SIDE_PLAYER, None);
            m.cargo = 6;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });

        // Primary destroyed: continue-lock must drop it and bind the survivor.
        units.iter_mut().find(|u| u.id == 2).unwrap().hp = 0;
        let mut b = open_battle(units);
        b.set_campaign(true);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ref),
            Some((0, 6)),
            "must replace destroyed pad with the other ready same-owner refinery"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(6));
        assert_eq!(b.credits(), 1000);
    }

    /// Destroyed dock during unload: no credit, cargo kept, no second invented dump.
    #[test]
    fn destroyed_dock_during_unload_does_not_credit_twice() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let mut units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 5,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(5, 3, 0, SIDE_PLAYER, None);
            m.cargo = 12;
            m.phase = Phase::Unloading;
            m.target_ref = Some((0, 0));
            m
        });

        units.iter_mut().find(|u| u.id == 2).unwrap().hp = 0;
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before, "destroyed pad must not settle");
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(12));
        assert!(
            harvest.miners.get(&1).map(|m| m.prefer_return) == Some(true),
            "cargo still needs delivery"
        );

        // Second pass still invents no credits without a ready dock.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(12));
    }

    /// JSON amount ore still ignores drain; set_map_ore does not publish.
    #[test]
    fn json_ore_and_set_map_ore_do_not_emit_until_gather() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut harvest = Harvest::new(&[[3, 3, 5]]);
        let mut n = 0;
        harvest.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0);

        harvest.set_map_ore(&[[7, 7, 2, 9]]);
        harvest.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0);
        // Legacy cell kept; map cell bound separately.
        assert_eq!(harvest.field.ore.get(&(3, 3)).copied(), Some(5));
        assert_eq!(harvest.field.ore.get(&(7, 7)).copied(), Some(3));
        assert!(!harvest.field.map_prices.contains_key(&(3, 3)));

        // Standing on the JSON cell: gather must not publish map-ore dirty events.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.field.ore.get(&(3, 3)).copied(), Some(4));
        harvest.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0, "unbound JSON ore must not emit draw updates");
    }

    fn map_ore_rules(storage: &str) -> Rules {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "HARV".into()), ("1".into(), "CMIN".into())],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GAREFN".into()), ("1".into(), "NAREFN".into())],
        );
        sections.insert(
            "General".into(),
            vec![("ChronoHarvTooFarDistance".into(), "50".into())],
        );
        sections.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        sections.insert("Cruentus".into(), vec![("Value".into(), "50".into())]);
        sections.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), storage.into()),
                ("Speed".into(), "4".into()),
            ],
        );
        sections.insert(
            "CMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "3".into()),
                ("Teleporter".into(), "yes".into()),
            ],
        );
        sections.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        sections.insert(
            "NAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        Rules::new(&sections)
    }

    /// Custom miner Dock= with mixed-case far pad only; near GAREFN is not allowed.
    fn dock_filter_rules(dock: &str) -> Rules {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "CUSTMIN".into()), ("1".into(), "HARV".into())],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![
                ("0".into(), "CUSTREF".into()),
                ("1".into(), "GAREFN".into()),
                ("2".into(), "NAREFN".into()),
            ],
        );
        sections.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        sections.insert(
            "CUSTMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
                ("Dock".into(), dock.into()),
            ],
        );
        sections.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        sections.insert(
            "CUSTREF".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
                ("Foundation".into(), "4x3".into()),
            ],
        );
        sections.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        sections.insert(
            "NAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        Rules::new(&sections)
    }

    #[test]
    fn dock_allow_rejects_near_wrong_type_keeps_far_allowed() {
        // Dock=NaReFn (mixed case): near GAREFN rejected, far NAREFN selected.
        let rules = dock_filter_rules("NaReFn");
        let narefn = rules.get("NAREFN").unwrap().index;
        assert_eq!(rules.dock_allow_list("CUSTMIN"), Some(&[narefn][..]));

        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CUSTMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 3, "NAREFN");

        // Near GAREFN at (2,2); far NAREFN at (2,8). Miner at dock edge of near pad.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let chosen = find_refinery(&b, &rules, &meta, 6, 3, SIDE_PLAYER, 1, None);
        assert_eq!(chosen, Some((2, 8)), "must skip nearer disallowed pad");
        assert!(
            !refinery_still_valid(&b, &rules, &meta, 2, 2, SIDE_PLAYER, 1),
            "near GAREFN must fail Dock filter"
        );
        assert!(refinery_still_valid(
            &b,
            &rules,
            &meta,
            2,
            8,
            SIDE_PLAYER,
            1
        ));
    }

    #[test]
    fn dock_allow_unknown_list_keeps_cargo_no_income() {
        let rules = dock_filter_rules("NOPE,ALSOMISSING");
        assert_eq!(rules.dock_allow_list("CUSTMIN"), Some(&[][..]));

        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CUSTMIN");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 40;
            m.loads = 2;
            m.phase = Phase::Unloading;
            m.target_ref = Some((2, 2));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before, "all-unknown Dock must not credit");
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(40));
        assert!(
            find_refinery(&b, &rules, &meta, 6, 3, SIDE_PLAYER, 1, None).is_none(),
            "no allowed pad → keep cargo and wait"
        );
    }

    #[test]
    fn dock_allow_reselects_when_cached_pad_fails_filter() {
        let rules = dock_filter_rules("CUSTREF");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CUSTMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 3, "CUSTREF");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 25;
            m.loads = 1;
            m.phase = Phase::MovingToRefinery;
            // Cached disallowed pad must be dropped and CUSTREF reselected.
            m.target_ref = Some((2, 2));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ref),
            Some((2, 8)),
            "must reselect allowed CUSTREF after cached GAREFN fails Dock"
        );
    }

    #[test]
    fn dock_allow_replaced_pad_cannot_bypass_on_settle() {
        // Miner allows only CUSTREF; settle under a GAREFN at the cached coords must not credit.
        let rules = dock_filter_rules("CUSTREF");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CUSTMIN");
        // Pad at (2,2) is GAREFN — replaced/wrong type vs Dock allow-list.
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 50;
            m.loads = 2;
            m.phase = Phase::Unloading;
            m.target_ref = Some((2, 2));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            b.credits(),
            before,
            "replaced disallowed pad must not settle"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(50));
    }

    #[test]
    fn dock_allow_tick_income_only_on_allowed_pad() {
        let rules = dock_filter_rules("garefn");
        assert!(rules.dock_allow_list("CUSTMIN").is_some());

        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CUSTMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 3, "NAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 75;
            m.loads = 2;
            m.phase = Phase::Unloading;
            m.target_ref = Some((2, 2));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            b.credits(),
            before + 75,
            "allowed GAREFN must grant real tick income"
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));

        // Same cargo under disallowed NAREFN at its edge must not grant.
        let units2 = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 9,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 8,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b2 = open_battle(units2);
        b2.set_campaign(true);
        let before2 = b2.credits();
        let mut harvest2 = Harvest::new(&[]);
        harvest2.miners.insert(1, {
            let mut m = Miner::new(
                6,
                9,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 40;
            m.loads = 2;
            m.phase = Phase::Unloading;
            m.target_ref = Some((2, 8));
            m
        });
        harvest2.tick(&mut b2, &rules, &meta);
        assert_eq!(b2.credits(), before2, "disallowed NAREFN must not grant");
        assert_eq!(harvest2.miners.get(&1).map(|m| m.cargo), Some(40));
    }

    /// Closed loop: gather → return → unload → resume same last_ore cell (player path).
    #[test]
    fn full_cycle_gather_return_unload_continues_last_ore() {
        let rules = profile_rules("50");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        // Storage 2, ore cell with plenty; stand on ore then dock edge after full.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[[8, 8, 200]]);

        // Two profiled loads → full.
        harvest.tick(&mut b, &rules, &meta);
        for _ in 0..MOVE_PERIOD {
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
        }
        assert!(harvest.miners.get(&1).unwrap().is_full());
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.last_ore),
            Some((8, 8))
        );

        // Park at dock edge and unload.
        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b2.set_campaign(true);
        let before = b2.credits();
        if let Some(miner) = harvest.miners.get_mut(&1) {
            miner.last_x = 4;
            miner.last_y = 1;
            miner.phase = Phase::MovingToRefinery;
            miner.target_ref = Some((0, 0));
        }
        harvest.tick(&mut b2, &rules, &meta);
        assert_eq!(b2.credits(), before + 50);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.phase), Some(Phase::Idle));

        // Next decide: prefer last_ore (8,8) over any nearer empty invent.
        harvest.tick(&mut b2, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ore),
            Some((8, 8)),
            "after unload must continue at last harvested ore cell"
        );
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::MovingToOre)
        );
    }

    /// Two full miners, one pad: first holds dock; second queues (no double unload).
    #[test]
    fn multi_miner_congestion_second_queues_until_dock_free() {
        let mut raw: Sections = BTreeMap::new();
        raw.insert("VehicleTypes".into(), vec![("0".into(), "HARV".into())]);
        raw.insert("BuildingTypes".into(), vec![("0".into(), "GAREFN".into())]);
        raw.insert(
            "General".into(),
            vec![
                ("ChronoHarvTooFarDistance".into(), "50".into()),
                ("HarvesterTooFarDistance".into(), "20".into()),
            ],
        );
        raw.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        raw.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        raw.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&raw);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "HARV");
        insert_meta(&mut meta, 3, "GAREFN");

        // pad GAREFN 4×3@(0,0) → dock (3,1), land (4,1).
        // Miner 1 on land (4,1) is inside REFINERY_NEAR=1 so one tick can unload;
        // miner 2@(9,3) stays outside the band (still approaching / may queue).
        // Same-pass dual-near congestion is covered by near_pair_*.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 9,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                4,
                1,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 50;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        harvest.miners.insert(2, {
            let mut m = Miner::new(
                9,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 50;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });

        // First tick: miner 1 near → unload; miner 2 still approaching / may queue.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before + 50, "first miner unloads once");
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        // Miner 2 must not have dumped in the same settle while 1 held the pad mid-tick;
        // after 1 releases, 2 may still be MovingToRefinery (not yet near).
        assert_eq!(harvest.miners.get(&2).map(|m| m.cargo), Some(50));
        assert!(
            matches!(
                harvest.miners.get(&2).map(|m| m.phase),
                Some(Phase::MovingToRefinery) | Some(Phase::Idle)
            ),
            "second miner waits or re-aims; does not invent a second pad"
        );
        assert!(
            harvest.docks.holders.len() <= 1,
            "at most one holder on the shared pad"
        );
    }

    /// Same-pass congestion when both miners sit inside REFINERY_NEAR=1.
    /// Land (4,1) and footprint-adjacent (4,0) on 4×3@(0,0); first unloads,
    /// deferred holder release keeps second from dumping in the same settle.
    #[test]
    fn near_pair_second_keeps_cargo_until_holder_flushes() {
        let mut raw: Sections = BTreeMap::new();
        raw.insert("VehicleTypes".into(), vec![("0".into(), "HARV".into())]);
        raw.insert("BuildingTypes".into(), vec![("0".into(), "GAREFN".into())]);
        raw.insert(
            "General".into(),
            vec![
                ("ChronoHarvTooFarDistance".into(), "50".into()),
                ("HarvesterTooFarDistance".into(), "20".into()),
            ],
        );
        raw.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        raw.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        raw.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&raw);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "HARV");
        insert_meta(&mut meta, 3, "GAREFN");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 4,
                y: 0,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                4,
                1,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 50;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        harvest.miners.insert(2, {
            let mut m = Miner::new(
                4,
                0,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 50;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before + 50, "first near miner unloads once");
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(
            harvest.miners.get(&2).map(|m| m.cargo),
            Some(50),
            "peer kept off the pad while holder deferred through the pass"
        );
    }

    /// Ore cell drained / unstandable while MovingToOre → drop and rescan (both sides).
    #[test]
    fn ore_invalidated_while_moving_drops_target_player_and_computer() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        insert_meta(&mut meta, 10, "HARV");
        insert_meta(&mut meta, 11, "NAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 6,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 10,
                side: SIDE_ENEMY,
                x: 8,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 11,
                side: SIDE_ENEMY,
                x: 6,
                y: 6,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[[4, 1, 5], [5, 1, 5]]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(1, 1, 0, SIDE_PLAYER, None);
            m.phase = Phase::MovingToOre;
            m.target_ore = Some((4, 1));
            m
        });
        harvest.miners.insert(10, {
            let mut m = Miner::new(8, 1, 0, SIDE_ENEMY, None);
            m.phase = Phase::MovingToOre;
            m.target_ore = Some((5, 1));
            m
        });

        // Drain both targeted cells before arrival.
        harvest.field.ore.remove(&(4, 1));
        harvest.field.ore.remove(&(5, 1));
        harvest.field.depleted.insert((4, 1));
        harvest.field.depleted.insert((5, 1));

        harvest.tick(&mut b, &rules, &meta);
        let _ = harvest.tick_enemy(&mut b, &rules, &meta);
        assert_ne!(
            harvest.miners.get(&1).and_then(|m| m.target_ore),
            Some((4, 1)),
            "player must drop depleted ore target"
        );
        assert_ne!(
            harvest.miners.get(&10).and_then(|m| m.target_ore),
            Some((5, 1)),
            "computer must drop depleted ore target on the same path"
        );
    }

    /// Far return with HarvesterTooFarDistance=0: queue instead of immediate dock reserve.
    #[test]
    fn too_far_queues_without_dock_reserve() {
        let mut raw: Sections = BTreeMap::new();
        raw.insert("VehicleTypes".into(), vec![("0".into(), "HARV".into())]);
        raw.insert("BuildingTypes".into(), vec![("0".into(), "GAREFN".into())]);
        raw.insert(
            "General".into(),
            vec![
                ("ChronoHarvTooFarDistance".into(), "50".into()),
                ("HarvesterTooFarDistance".into(), "0".into()),
            ],
        );
        raw.insert("Riparius".into(), vec![("Value".into(), "25".into())]);
        raw.insert(
            "HARV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "2".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        raw.insert(
            "GAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&raw);
        assert_eq!(rules.harvester_too_far, 0);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 10,
                y: 10,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                10,
                10,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 40;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });

        harvest.tick(&mut b, &rules, &meta);
        assert!(
            harvest.docks.holders.is_empty(),
            "too-far return must not reserve the pad"
        );
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::MovingToRefinery)
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(40));
    }

    /// Interrupt releases dock hold so a peer can claim the pad.
    #[test]
    fn interrupt_releases_dock_for_peer() {
        let rules = profile_rules("50");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "HARV");
        insert_meta(&mut meta, 3, "GAREFN");

        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 7,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[]);
        harvest.docks.holders.insert((0, 0), 1);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                6,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 40;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        harvest.miners.insert(2, {
            let mut m = Miner::new(
                7,
                3,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 2,
                    teleporter: false,
                    max_recall: 50,
                }),
            );
            m.cargo = 40;
            m.loads = 2;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });

        harvest.interrupt(&[1], b.tick_count());
        assert!(
            !harvest.docks.holders.contains_key(&(0, 0)),
            "interrupt must free the dock slot"
        );
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Interrupted)
        );
    }

    #[test]
    fn gather_at_pins_ore_and_clears_interrupt() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 100,
            kind: KIND_TANK,
        }]);
        let mut harvest = Harvest::new(&[[5, 5, 40]]);
        harvest.prepare(&mut b, &rules, &meta, Pass::Player);
        harvest.interrupt(&[1], 0);
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Interrupted)
        );
        harvest.gather_at(&mut b, &[1], 5, 5, 10);
        let m = harvest.miners.get(&1).unwrap();
        assert_eq!(m.phase, Phase::MovingToOre);
        assert_eq!(m.target_ore, Some((5, 5)));
        assert!(m.explicit_gather);
    }

    #[test]
    fn dock_at_forces_player_pad() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 6,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 1000,
                kind: KIND_BASE,
            },
        ]);
        let mut harvest = Harvest::new(&[]);
        harvest.prepare(&mut b, &rules, &meta, Pass::Player);
        if let Some(m) = harvest.miners.get_mut(&1) {
            m.cargo = 25;
            m.loads = 1;
            m.ore_loads = 1;
        }
        harvest.dock_at(&mut b, &rules, &meta, &[(1, 2)], 5);
        assert_eq!(harvest.docks.forced_pad(1), Some((0, 0)));
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::MovingToRefinery)
        );
        assert_eq!(
            harvest.miners.get(&1).and_then(|m| m.target_ref),
            Some((0, 0))
        );
    }

    #[test]
    fn ore_growth_stacks_neighbor_on_interval() {
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 1,
            kind: KIND_TANK,
        }]);
        let mut harvest = Harvest::new(&[[2, 2, 5]]);
        harvest.set_growth_flags(true, false);
        assert!(b.can_place(3, 2, 1, 1));
        harvest
            .field
            .tick_growth(&mut b, 300, super::ore::GROWTH_INTERVAL);
        let grew = harvest.field.ore.contains_key(&(3, 2))
            || harvest.field.ore.contains_key(&(2, 3))
            || harvest.field.ore.contains_key(&(1, 2))
            || harvest.field.ore.contains_key(&(2, 1))
            || harvest.field.ore.get(&(2, 2)).copied().unwrap_or(0) > 5;
        assert!(grew, "growth pulse must stack or sprout a neighbor");
    }

    #[test]
    fn slave_master_type_requires_enslaves() {
        let rules = test_rules();
        assert!(!super::is_slave_master_type(&rules, "HARV"));
        assert!(!super::is_slave_master_type(&rules, "GAREFN"));
    }

    /// Incremental refresh must not wipe unrelated map-ore cells (main-loop contract).
    #[test]
    fn refresh_map_ore_keeps_neighbor_cells() {
        let mut harvest = Harvest::new(&[]);
        harvest.set_map_ore(&[[1, 1, 2, 10], [3, 3, 4, 20]]);
        assert_eq!(harvest.field.stock((1, 1)), 3);
        assert_eq!(harvest.field.stock((3, 3)), 5);
        harvest.refresh_map_ore(&mut open_battle(Vec::new()), &[[1, 1, 0, 10]]);
        assert_eq!(harvest.field.stock((1, 1)), 1, "updated cell");
        assert_eq!(
            harvest.field.stock((3, 3)),
            5,
            "neighbor must survive single-cell refresh"
        );
        assert_eq!(harvest.field.map_prices.get(&(3, 3)).copied(), Some(20));
        let mut dirty = Vec::new();
        harvest.drain_ore_updates(|x, y, frame| dirty.push((x, y, frame)));
        assert!(
            dirty.iter().any(|&(x, y, _)| x == 1 && y == 1),
            "refresh emits dirty for the touched cell"
        );
        assert!(
            !dirty.iter().any(|&(x, y, _)| x == 3 && y == 3),
            "neighbor must not be dirtied"
        );
    }

    /// Near pad enters Docking then Unloading in one economy pass when facing is free.
    #[test]
    fn near_pad_docks_then_unloads_same_tick_without_body_turn() {
        let rules = test_rules();
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HARV");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        let before = b.credits();
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(3, 1, 0, SIDE_PLAYER, None);
            m.cargo = 40;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        let _ = harvest.docks.try_reserve((0, 0), 1);
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before + 40);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.phase), Some(Phase::Idle));
    }

    /// Forced DockOrder skips ChronoHarvTooFarDistance so recall may still fire.
    #[test]
    fn chrono_forced_pad_bypasses_max_recall_ceiling() {
        let rules = profile_rules("3");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "CMIN");
        insert_meta(&mut meta, 2, "GAREFN");
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 10,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        b.set_worker(1, true);
        let mut harvest = Harvest::new(&[]);
        harvest.miners.insert(1, {
            let mut m = Miner::new(
                10,
                1,
                0,
                SIDE_PLAYER,
                Some(MinerProfile {
                    storage: 3,
                    teleporter: true,
                    max_recall: 3,
                }),
            );
            m.cargo = 30;
            m.loads = 1;
            m.ore_loads = 1;
            m.phase = Phase::MovingToRefinery;
            m.target_ref = Some((0, 0));
            m
        });
        assert!(
            harvest
                .docks
                .force_pad(&b, &rules, &meta, 1, SIDE_PLAYER, (0, 0))
        );
        let _ = harvest.docks.try_reserve((0, 0), 1);
        // Docking tile for 4×3 at (0,0) is (3,1); dist from (10,1) = 7 > max_recall 3.
        let (dock_x, dock_y) = super::docking_tile(0, 0, 4, 3);
        let dist = super::chebyshev(10, 1, dock_x, dock_y);
        assert!(dist > 3, "precondition dist={dist}");
        harvest.tick(&mut b, &rules, &meta);
        let u = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_ne!(
            (u.x, u.y),
            (10, 1),
            "forced chrono must recall past max_recall"
        );
    }

    /// FreeSlaves on master loss: crew leave the yard (control released).
    #[test]
    fn slave_yard_frees_crew_when_master_dies() {
        let mut sections: Sections = BTreeMap::new();
        sections.insert("BuildingTypes".into(), vec![("0".into(), "YAREFN".into())]);
        sections.insert("InfantryTypes".into(), vec![("0".into(), "SLAVE".into())]);
        sections.insert(
            "YAREFN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Refinery".into(), "yes".into()),
                ("Enslaves".into(), "SLAVE".into()),
                ("SlavesNumber".into(), "1".into()),
                ("SlaveRegenRate".into(), "100".into()),
            ],
        );
        sections.insert(
            "SLAVE".into(),
            vec![
                ("Strength".into(), "50".into()),
                ("Storage".into(), "1".into()),
                ("HarvestRate".into(), "3".into()),
                ("Speed".into(), "4".into()),
            ],
        );
        let rules = Rules::new(&sections);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "YAREFN");
        let mut b = open_battle(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BASE,
        }]);
        let mut next_id = 2u32;
        let mut harvest = Harvest::new(&[[5, 5, 40]]);
        harvest.prepare(&mut b, &rules, &meta, Pass::Both);
        assert!(harvest.slaves.is_master(1));
        harvest.slaves.tick_spawn(
            &mut b,
            &rules,
            &mut harvest.field,
            &mut [0u32; 256],
            &mut meta,
            &mut next_id,
            None,
        );
        let crew: Vec<Unit> = b
            .units()
            .iter()
            .filter(|u| u.id != 1 && u.hp > 0)
            .copied()
            .collect();
        assert!(!crew.is_empty(), "enslaves master must spawn crew");
        for u in &crew {
            assert!(harvest.slaves.is_slave_unit(u.id));
        }
        let mut survivors = harvest.slaves.clone();
        let mut master_only = open_battle(vec![b.units()[0]]);
        survivors.reap(&mut master_only, 1);
        assert!(survivors.is_master(1));
        for u in &crew {
            assert!(
                !survivors.is_slave_unit(u.id),
                "lost crew must leave the reverse index"
            );
        }
        let mut changed = harvest.slaves.clone();
        let mut renamed = meta.clone();
        insert_meta(&mut renamed, 1, "OTHER");
        harvest.roster.refresh(&b, &rules, &renamed);
        changed.sync(&b, &rules, &harvest.roster);
        assert!(!changed.is_master(1));
        for u in &crew {
            assert!(
                !changed.is_slave_unit(u.id),
                "morphing out of a master must detach the crew"
            );
        }
        // Master absent ⇒ reap FreeSlaves (yard still tracks the dead master).
        let mut orphan = open_battle(crew.clone());
        harvest.slaves.reap(&mut orphan, 1);
        assert!(!harvest.slaves.is_master(1));
        for u in &crew {
            assert!(
                !harvest.slaves.is_slave_unit(u.id),
                "freed slave {} must leave the yard",
                u.id
            );
        }
    }
}
