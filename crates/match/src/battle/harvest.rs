//! Ore harvest / return-to-refinery state machine (GatherOre + ReturnOre).
//!
//! Player miners use `Battle::move_to` + `Battle::grant`. Computer miners (via
//! `tick_opponents`, with `tick_enemy` as legacy adapter) use
//! `Battle::ai_move_for` + `set_worker`, share one ore map / depleted set, dock
//! at same-side refineries, and accumulate unload income by raw side.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rera21_sim::battle::{SIDE_ENEMY, SIDE_PLAYER, Unit};

use crate::rules::MinerProfile;

use super::{Battle, Rules, UnitMeta};

/// Re-issue move orders at most this often (matches classic 15-tick harvest pacing).
const MOVE_PERIOD: u32 = 15;
/// Map-bound gather with a live dock: shovel at N, resume/decide at N+16
/// (15 blocking WaitTicks after WaitMinutes(1/60) with BASE_TICKS_PER_SECOND=15).
const MAP_GATHER_GAP: u32 = 16;
/// Throttle full ore / refinery rescans while a miner is waiting.
const SCAN_PERIOD: u32 = 30;
/// Default harvester `Storage` when rules do not expose a capacity field.
const DEFAULT_CAPACITY: u32 = 28;
/// Ore units collected per harvest tick while standing on a stocked cell.
const GATHER_RATE: u32 = 1;
/// Chebyshev distance that counts as “near” a refinery for unloading.
const REFINERY_NEAR: i32 = 1;
/// No position progress for this many ticks → drop target and rescan.
const STUCK_TICKS: u32 = 90;
/// After a manual interrupt, wait this many ticks before auto-mining again.
const RESUME_AFTER: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    MovingToOre,
    Harvesting,
    MovingToRefinery,
    Unloading,
    Interrupted,
}

#[derive(Clone, Debug)]
struct Miner {
    side: u8,
    phase: Phase,
    /// Accumulated credit value (profiled) or legacy unit cargo.
    cargo: u32,
    capacity: u32,
    /// Resolved once at miner creation; `None` keeps legacy gather/full rules.
    profile: Option<MinerProfile>,
    /// Portion count toward `profile.storage` (ignored without profile).
    loads: u32,
    target_ore: Option<(i32, i32)>,
    target_ref: Option<(i32, i32)>,
    /// Ore cell that recently failed (stuck); skipped until no alternative remains.
    skip_ore: Option<(i32, i32)>,
    last_move_tick: Option<u32>,
    last_scan_tick: Option<u32>,
    /// Last profiled gather tick (15-tick pacing); cleared on unload.
    last_gather_tick: Option<u32>,
    /// Map-bound docked shovel: block full/empty/next until this tick (N+16).
    gather_resume_tick: Option<u32>,
    last_progress_tick: u32,
    last_x: i32,
    last_y: i32,
    interrupt_tick: u32,
    /// After ownership change with cargo: deliver to the new owner's dock even
    /// when not full and ore is nearby. Cleared on unload / interrupt / empty.
    prefer_return: bool,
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
            cargo: 0,
            capacity: DEFAULT_CAPACITY,
            profile,
            loads: 0,
            target_ore: None,
            target_ref: None,
            skip_ore: None,
            last_move_tick: None,
            last_scan_tick: None,
            last_gather_tick: None,
            gather_resume_tick: None,
            last_progress_tick: tick,
            last_x: x,
            last_y: y,
            interrupt_tick: 0,
            prefer_return: false,
        }
    }

    fn is_full(&self) -> bool {
        match self.profile {
            Some(p) => self.loads >= p.storage,
            None => self.cargo >= self.capacity,
        }
    }

    fn is_empty(&self) -> bool {
        self.cargo == 0
    }
}

/// Per-session ore stockpile and harvester AI.
#[derive(Default)]
pub(super) struct Harvest {
    /// Cell reserves. JSON `StartRequest::ore` keeps legacy credit/unit amounts.
    /// Map-bound cells (see `map_prices`) store remaining gather *actions* as
    /// `overlay_data + 1` — not credits.
    ore: BTreeMap<(i32, i32), i32>,
    /// Gem cells that still had stock when tagged (use `gem_value` per portion).
    gems: BTreeSet<(i32, i32)>,
    /// Cells whose stock reached zero (stable sorted order via BTreeSet).
    depleted_cells: BTreeSet<(i32, i32)>,
    /// Active miner state by unit id (sorted iteration). All sides share this
    /// map; player / computer tick paths each advance only their miners once.
    miners: BTreeMap<u32, Miner>,
    /// Per-portion credit price for map-bound overlays only (independent of `ore`).
    map_prices: BTreeMap<(i32, i32), u32>,
    /// Dirty map-ore draw updates `(x, y, Some(data)|None)`; drained each publish.
    ore_dirty: Vec<(i32, i32, Option<u8>)>,
}

impl Harvest {
    /// Build from start payload `ore: [[x, y, amount], ...]`. Non-positive amounts ignored.
    pub(super) fn new(ore: &[[i32; 3]]) -> Self {
        let mut harvest = Self::default();
        for row in ore {
            let x = row[0];
            let y = row[1];
            let amount = row[2];
            if amount <= 0 {
                continue;
            }
            let entry = harvest.ore.entry((x, y)).or_insert(0);
            *entry = entry.saturating_add(amount);
        }
        harvest
    }

    /// Tag gem cells that currently hold stock; others are ignored.
    pub(super) fn with_gems(mut self, cells: &[[i32; 2]]) -> Self {
        for cell in cells {
            let key = (cell[0], cell[1]);
            if self.ore.get(&key).copied().unwrap_or(0) > 0 {
                self.gems.insert(key);
            }
        }
        self
    }

    /// One player harvest AI step. Does not drive computer miners.
    /// Caller advances `Battle::tick` separately.
    pub(super) fn tick(&mut self, b: &mut Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let tick = b.tick_count();
        self.reap_dead(b);
        self.reconcile_sides(b);
        self.sync_miners(b, rules, meta, tick, SIDE_PLAYER);

        let miner_ids: Vec<u32> = self
            .miners
            .iter()
            .filter(|(_, m)| m.side == SIDE_PLAYER)
            .map(|(&id, _)| id)
            .collect();
        for id in miner_ids {
            let _ = self.tick_miner(b, rules, meta, id, tick);
        }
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
        let tick = b.tick_count();
        self.reap_dead(b);
        self.reconcile_sides(b);
        self.sync_computer_miners(b, rules, meta, tick);

        let miner_ids: Vec<u32> = self
            .miners
            .iter()
            .filter(|(_, m)| m.side != SIDE_PLAYER && b.is_combatant(m.side))
            .map(|(&id, _)| id)
            .collect();
        for id in miner_ids {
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

    /// Player move / stop / attack: pause auto-mining for these units.
    pub(super) fn interrupt(&mut self, ids: &[u32], tick: u32) {
        let mut ordered = ids.to_vec();
        ordered.sort_unstable();
        ordered.dedup();
        for id in ordered {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.phase = Phase::Interrupted;
                miner.interrupt_tick = tick;
                miner.target_ore = None;
                miner.target_ref = None;
                miner.skip_ore = None;
                miner.last_move_tick = None;
                miner.gather_resume_tick = None;
                miner.prefer_return = false;
            }
        }
    }

    /// Cells fully drained this session, sorted by (x, y).
    pub(super) fn depleted(&self) -> Vec<[i32; 2]> {
        self.depleted_cells.iter().map(|&(x, y)| [x, y]).collect()
    }

    /// Bind native map overlays. Each row is `[rx, ry, data, price_per_portion]`.
    /// Writes action counts (`data + 1`) into `ore` and prices into `map_prices`.
    /// Replaces any previous map binding; does not emit draw updates.
    pub(super) fn set_map_ore(&mut self, cells: &[[i32; 4]]) {
        let old_keys: Vec<(i32, i32)> = self.map_prices.keys().copied().collect();
        for key in old_keys {
            self.ore.remove(&key);
            self.gems.remove(&key);
            self.depleted_cells.remove(&key);
        }
        self.map_prices.clear();
        for row in cells {
            let x = row[0];
            let y = row[1];
            let data = row[2];
            let price = row[3];
            let key = (x, y);
            // Overlay data is the live frame; actions = data + 1 (last clears only).
            let actions = data.saturating_add(1);
            self.ore.insert(key, actions);
            self.map_prices.insert(key, price as u32);
            self.depleted_cells.remove(&key);
        }
    }

    /// Publish map-ore cell changes since the last drain. `Some(data)` = new frame,
    /// `None` = removed. Order matches actual gathers; cleared afterward.
    pub(super) fn drain_ore_updates(&mut self, mut apply: impl FnMut(i32, i32, Option<u8>)) {
        for (x, y, frame) in self.ore_dirty.drain(..) {
            apply(x, y, frame);
        }
    }
}

impl Harvest {
    fn reap_dead(&mut self, b: &Battle) {
        // Sorted roster: binary lookup per miner — no per-tick full-id set copy.
        let units = b.units();
        self.miners
            .retain(|id, _| matches!(super::unit_by_sorted_id(units, *id), Some(u) if u.hp > 0));
    }

    /// Mind-control / release: adopt `Unit.side`, drop ore/refinery targets, keep cargo.
    fn reconcile_sides(&mut self, b: &Battle) {
        // Sorted roster: side by id binary search — no per-tick full (id→side) hash.
        let units = b.units();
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
        }
    }

    fn sync_miners(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        tick: u32,
        side: u8,
    ) {
        let candidates: Vec<(u32, i32, i32)> = b
            .units()
            .iter()
            .filter(|unit| unit.hp > 0 && unit.side == side)
            .filter(|unit| {
                meta.get(&unit.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|type_id| is_harvester(type_id, rules))
            })
            .map(|unit| (unit.id, unit.x, unit.y))
            .collect();
        for (id, x, y) in candidates {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.miners.entry(id) {
                let profile = meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|type_id| rules.miner_profile(type_id));
                slot.insert(Miner::new(x, y, tick, side, profile));
                // Armed ore trucks must not take skirmish map-wide auto-attack.
                b.set_worker(id, true);
            }
        }
    }

    /// Register living computer combatant harvesters once (not per-AI map walks).
    fn sync_computer_miners(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        tick: u32,
    ) {
        let candidates: Vec<(u32, i32, i32, u8)> = b
            .units()
            .iter()
            .filter(|unit| unit.hp > 0 && unit.side != SIDE_PLAYER && b.is_combatant(unit.side))
            .filter(|unit| {
                meta.get(&unit.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|type_id| is_harvester(type_id, rules))
            })
            .map(|unit| (unit.id, unit.x, unit.y, unit.side))
            .collect();
        for (id, x, y, side) in candidates {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.miners.entry(id) {
                let profile = meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|type_id| rules.miner_profile(type_id));
                slot.insert(Miner::new(x, y, tick, side, profile));
                b.set_worker(id, true);
            }
        }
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
        let Some(unit) = b.units().iter().find(|u| u.id == id).copied() else {
            return 0;
        };
        if unit.hp <= 0 {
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

        // Resume after manual interrupt cooldown.
        {
            let Some(miner) = self.miners.get_mut(&id) else {
                return 0;
            };
            if miner.phase == Phase::Interrupted {
                if tick.saturating_sub(miner.interrupt_tick) < RESUME_AFTER {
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
        for _ in 0..8 {
            let phase = match self.miners.get(&id) {
                Some(m) => m.phase,
                None => return 0,
            };
            let step = MinerStep {
                id,
                tick,
                pos: (unit.x, unit.y),
                side,
            };
            let cont = match phase {
                Phase::Interrupted => return 0,
                Phase::Idle => self.decide_idle(b, rules, meta, step),
                Phase::MovingToOre => self.drive_to_ore(b, step),
                Phase::Harvesting => self.gather(b, rules, meta, step),
                Phase::MovingToRefinery => self.drive_to_refinery(b, rules, meta, step),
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
        let (throttle, has_cargo, full, profiled, prefer_return) = {
            let Some(miner) = self.miners.get(&step.id) else {
                return false;
            };
            let throttle = miner.last_scan_tick.is_some_and(|last| {
                step.tick.saturating_sub(last) < SCAN_PERIOD && miner.target_ore.is_none()
            });
            (
                throttle,
                !miner.is_empty(),
                miner.is_full(),
                miner.profile.is_some(),
                miner.prefer_return,
            )
        };
        if throttle {
            return false;
        }
        if let Some(miner) = self.miners.get_mut(&step.id) {
            miner.last_scan_tick = Some(step.tick);
        }

        // Profiled + not full: prefer another ore cell before docking — unless a
        // post-capture delivery must go to the new owner's ready dock first.
        if profiled && has_cargo && !full && !prefer_return {
            if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.target_ore = Some((ox, oy));
                    miner.phase = Phase::MovingToOre;
                    miner.last_move_tick = None;
                    miner.last_progress_tick = step.tick;
                }
                return true;
            }
        }

        if has_cargo {
            if let Some((rx, ry)) =
                find_refinery(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id)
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

        if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.target_ore = Some((ox, oy));
                miner.phase = Phase::MovingToOre;
                miner.last_move_tick = None;
                miner.last_progress_tick = step.tick;
            }
            true
        } else {
            false
        }
    }

    fn drive_to_ore(&mut self, b: &mut Battle, step: MinerStep) -> bool {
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

        if self.ore.get(&(ox, oy)).copied().unwrap_or(0) <= 0 {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.target_ore = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
            }
            return true;
        }

        // Must stand on the cell — no remote / through-air mining.
        if x == ox && y == oy {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.phase = Phase::Harvesting;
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
            if let Some((nx, ny)) = self.pick_ore(b, x, y, Some(failed)) {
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
            // Map-bound docked wait: hold full/empty/next-shovel until resume tick.
            if let Some(resume) = miner.gather_resume_tick {
                if step.tick < resume {
                    return false;
                }
                miner.gather_resume_tick = None;
            }
            if profiled {
                let due = match miner.last_gather_tick {
                    None => true,
                    Some(last) => step.tick.saturating_sub(last) >= MOVE_PERIOD,
                };
                if !due {
                    return false;
                }
            }
            // Full/empty decisions run only after the wait gate (map docked path).
            if miner.is_full() {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.last_scan_tick = None;
                return true;
            }
        }

        let stock = self.ore.get(&step.pos).copied().unwrap_or(0);
        if stock <= 0 {
            return self.after_empty_cell(b, rules, meta, step, profiled);
        }

        // Map-bound cells use action counts + per-portion prices (not JSON amounts).
        if self.map_prices.contains_key(&step.pos) {
            return self.gather_map(b, rules, meta, step, stock, profiled);
        }

        if profiled {
            return self.gather_profiled(b, rules, step, stock);
        }

        let take = (GATHER_RATE as i32).min(stock);
        if take > 0 {
            let left = stock - take;
            if left <= 0 {
                self.ore.remove(&step.pos);
                self.depleted_cells.insert(step.pos);
            } else {
                self.ore.insert(step.pos, left);
            }
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.cargo = miner.cargo.saturating_add(take as u32).min(miner.capacity);
                miner.last_progress_tick = step.tick;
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
        let price = self.map_prices.get(&pos).copied().unwrap_or(0);
        let load = actions > 1;
        let left = actions - 1;
        if left <= 0 {
            self.ore.remove(&pos);
            self.depleted_cells.insert(pos);
            self.map_prices.remove(&pos);
            self.gems.remove(&pos);
            self.ore_dirty.push((pos.0, pos.1, None));
        } else {
            self.ore.insert(pos, left);
            // Live frame equals remaining actions minus one.
            let frame = u8::try_from(left - 1).unwrap_or(u8::MAX);
            self.ore_dirty.push((pos.0, pos.1, Some(frame)));
        }

        {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            if load {
                if profiled {
                    miner.cargo = miner.cargo.saturating_add(price);
                    miner.loads = miner.loads.saturating_add(1);
                } else {
                    miner.cargo = miner.cargo.saturating_add(price).min(miner.capacity);
                }
            }
            if profiled {
                miner.last_gather_tick = Some(step.tick);
            }
            miner.last_progress_tick = step.tick;
            if miner.skip_ore == Some(pos) {
                miner.skip_ore = None;
            }
        }

        // Standard map miner with a live dock: 15 blocking ticks, resume at +16
        // before full / empty / retarget (including final clear and full load).
        if profiled {
            let has_refinery =
                find_refinery(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id).is_some();
            if has_refinery {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.gather_resume_tick = Some(step.tick.saturating_add(MAP_GATHER_GAP));
                }
                // TODO(compat): explicit gather orders share this wait; not wired yet.
                return false;
            }
            // TODO(compat): no-refinery map gather has no wait child; keep immediate switch.
        }

        {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            if miner.is_full() {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.last_scan_tick = None;
                return true;
            }
        }

        if left <= 0 {
            if profiled {
                if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
                    if let Some(miner) = self.miners.get_mut(&step.id) {
                        miner.target_ore = Some((ox, oy));
                        miner.phase = Phase::MovingToOre;
                        miner.last_move_tick = None;
                        miner.last_progress_tick = step.tick;
                    }
                    return true;
                }
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.phase = Phase::Idle;
                    miner.target_ore = None;
                    miner.last_scan_tick = None;
                }
                return true;
            }
            return self.after_empty_cell(b, rules, meta, step, profiled);
        }
        false
    }

    /// Profiled gather: one portion per 15 ticks, priced by ore/gem value, no overdraw.
    fn gather_profiled(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        step: MinerStep,
        stock: i32,
    ) -> bool {
        let price = self.cell_price(rules, step.pos);
        let take = (price as i32).min(stock);
        if take <= 0 {
            return false;
        }
        let left = stock - take;
        if left <= 0 {
            self.ore.remove(&step.pos);
            self.depleted_cells.insert(step.pos);
        } else {
            self.ore.insert(step.pos, left);
        }
        let depleted = left <= 0;
        {
            let Some(miner) = self.miners.get_mut(&step.id) else {
                return false;
            };
            miner.cargo = miner.cargo.saturating_add(take as u32);
            miner.loads = miner.loads.saturating_add(1);
            miner.last_gather_tick = Some(step.tick);
            miner.last_progress_tick = step.tick;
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
        if depleted {
            // Not full: prefer the next stocked cell before returning.
            if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.target_ore = Some((ox, oy));
                    miner.phase = Phase::MovingToOre;
                    miner.last_move_tick = None;
                    miner.last_progress_tick = step.tick;
                }
                return true;
            }
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.last_scan_tick = None;
            }
            return true;
        }
        false
    }

    fn after_empty_cell(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        step: MinerStep,
        profiled: bool,
    ) -> bool {
        let (cargo, full) = self
            .miners
            .get(&step.id)
            .map(|m| (m.cargo, m.is_full()))
            .unwrap_or((0, true));

        // Profiled + not full: hunt another patch before docking.
        if profiled && !full {
            if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.target_ore = Some((ox, oy));
                    miner.phase = Phase::MovingToOre;
                    miner.last_move_tick = None;
                    miner.last_progress_tick = step.tick;
                }
                return true;
            }
            if cargo > 0
                && find_refinery(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id)
                    .is_some()
            {
                if let Some(miner) = self.miners.get_mut(&step.id) {
                    miner.phase = Phase::Idle;
                    miner.target_ore = None;
                    miner.last_scan_tick = None;
                }
                return true;
            }
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.skip_ore = None;
                miner.last_scan_tick = None;
            }
            return true;
        }

        // Legacy: return load or seek another patch.
        if cargo > 0
            && find_refinery(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id).is_some()
        {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ore = None;
                miner.last_scan_tick = None;
            }
            return true;
        }
        if let Some((ox, oy)) = self.claim_ore(b, step.id, step.pos.0, step.pos.1) {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.target_ore = Some((ox, oy));
                miner.phase = Phase::MovingToOre;
                miner.last_move_tick = None;
                miner.last_progress_tick = step.tick;
            }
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
        if self.gems.contains(&pos) {
            rules.gem_value
        } else {
            rules.ore_value
        }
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
        if empty {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Idle;
                miner.target_ref = None;
                miner.target_ore = None;
                miner.last_scan_tick = None;
                miner.last_progress_tick = step.tick;
            }
            return true;
        }

        let cached = self.miners.get(&step.id).and_then(|m| m.target_ref);
        let (rx, ry) = match cached {
            Some(t) if refinery_still_valid(b, rules, meta, t.0, t.1, step.side, step.id) => t,
            _ => match find_refinery(b, rules, meta, step.pos.0, step.pos.1, step.side, step.id) {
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
            },
        };

        let (fw, fh) = refinery_footprint_at(b, rules, meta, rx, ry, step.side, step.id);
        // Near = within REFINERY_NEAR of the real footprint edge (not anchor-only / not map 0,0).
        if dist_to_rect(step.pos.0, step.pos.1, rx, ry, fw, fh) <= REFINERY_NEAR {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.phase = Phase::Unloading;
                miner.last_move_tick = None;
            }
            return true;
        }

        if self.miner_stuck(step.id, step.tick) {
            if let Some(miner) = self.miners.get_mut(&step.id) {
                miner.target_ref = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_progress_tick = step.tick;
            }
            return true;
        }

        let (dock_x, dock_y) = docking_tile(rx, ry, fw, fh);

        // Chrono miner: exact recall to the cell right of the in-pad docking tile.
        if self.try_chrono_recall(b, step, dock_x, dock_y) {
            return false;
        }

        self.maybe_move(b, step.id, step.tick, dock_x, dock_y);
        false
    }

    /// Teleport home when enabled, in range, and not yet adjacent. Landing is the
    /// outside cell immediately right of `docking_tile`. Success ends the frame.
    fn try_chrono_recall(&self, b: &mut Battle, step: MinerStep, dock_x: i32, dock_y: i32) -> bool {
        let Some(profile) = self.miners.get(&step.id).and_then(|m| m.profile) else {
            return false;
        };
        if !profile.teleporter || profile.max_recall == 0 {
            return false;
        }
        let dist = chebyshev(step.pos.0, step.pos.1, dock_x, dock_y);
        if dist <= 1 {
            return false;
        }
        let max = i32::try_from(profile.max_recall).unwrap_or(i32::MAX);
        if dist > max {
            return false;
        }
        // Docking tile sits on the footprint edge; land on its right-outer neighbor.
        let land_x = dock_x.saturating_add(1);
        let land_y = dock_y;
        b.recall_worker(step.id, land_x, land_y)
    }

    /// Player: grant ledger. Computer: return amount for `tick_opponents` income.
    /// Settles only while a ready same-owner dock is still under the miner; a
    /// destroyed / buildup / foreign pad keeps cargo and does not credit anyone.
    fn unload(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
        pos: (i32, i32),
    ) -> u32 {
        let (amount, side, target) = {
            let Some(miner) = self.miners.get(&id) else {
                return 0;
            };
            (miner.cargo, miner.side, miner.target_ref)
        };
        if amount == 0 {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.cargo = 0;
                miner.loads = 0;
                miner.last_gather_tick = None;
                miner.gather_resume_tick = None;
                miner.target_ref = None;
                miner.target_ore = None;
                miner.prefer_return = false;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_move_tick = None;
            }
            return 0;
        }

        let dock_ok = match target {
            Some((rx, ry)) if refinery_still_valid(b, rules, meta, rx, ry, side, id) => {
                let (fw, fh) = refinery_footprint_at(b, rules, meta, rx, ry, side, id);
                dist_to_rect(pos.0, pos.1, rx, ry, fw, fh) <= REFINERY_NEAR
            }
            _ => false,
        };
        if !dock_ok {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.target_ref = None;
                miner.phase = Phase::Idle;
                miner.last_scan_tick = None;
                miner.last_move_tick = None;
                miner.prefer_return = true;
            }
            return 0;
        }

        if let Some(miner) = self.miners.get_mut(&id) {
            miner.cargo = 0;
            miner.loads = 0;
            miner.last_gather_tick = None;
            miner.gather_resume_tick = None;
            miner.target_ref = None;
            miner.target_ore = None;
            miner.prefer_return = false;
            miner.phase = Phase::Idle;
            miner.last_scan_tick = None;
            miner.last_move_tick = None;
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
    fn claim_ore(&mut self, b: &Battle, id: u32, x: i32, y: i32) -> Option<(i32, i32)> {
        let skip = self.miners.get(&id).and_then(|m| m.skip_ore);
        if let Some(picked) = self.pick_ore(b, x, y, skip) {
            return Some(picked);
        }
        if skip.is_some() {
            if let Some(miner) = self.miners.get_mut(&id) {
                miner.skip_ore = None;
            }
            return self.pick_ore(b, x, y, None);
        }
        None
    }

    /// Closest stocked, standable ore cell; stable by (dist, x, y). Optional exclude.
    /// Uses `Battle::can_place(1,1)` per candidate (self cell exempt) — no per-cell unit scan here.
    fn pick_ore(
        &self,
        b: &Battle,
        x: i32,
        y: i32,
        exclude: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let mut best: Option<(i32, i32, i32)> = None; // dist, ox, oy
        for (&(ox, oy), &amount) in &self.ore {
            if amount <= 0 {
                continue;
            }
            if exclude == Some((ox, oy)) {
                continue;
            }
            if !ore_cell_standable(b, x, y, ox, oy) {
                continue;
            }
            let dist = chebyshev(x, y, ox, oy);
            let key = (dist, ox, oy);
            match best {
                None => best = Some(key),
                Some(cur) if key < cur => best = Some(key),
                _ => {}
            }
        }
        best.map(|(_, ox, oy)| (ox, oy))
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

fn is_harvester(type_id: &str, rules: &Rules) -> bool {
    if let Some(techno) = rules.get(type_id) {
        if techno.harvester {
            return true;
        }
    }
    named_harvester(type_id)
}

fn is_refinery(type_id: &str, rules: &Rules) -> bool {
    if let Some(techno) = rules.get(type_id) {
        if techno.refinery {
            return true;
        }
    }
    named_refinery(type_id)
}

fn named_harvester(type_id: &str) -> bool {
    eq_id(type_id, "HARV")
        || eq_id(type_id, "CMIN")
        || eq_id(type_id, "SMIN")
        || eq_id(type_id, "HORV")
}

fn named_refinery(type_id: &str) -> bool {
    eq_id(type_id, "GAREFN") || eq_id(type_id, "NAREFN") || eq_id(type_id, "YAREFN")
}

fn eq_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

/// Chebyshev distance from a point to an inclusive axis-aligned footprint rectangle.
fn dist_to_rect(px: i32, py: i32, ax: i32, ay: i32, w: i32, h: i32) -> i32 {
    let x1 = ax;
    let y1 = ay;
    let x2 = ax.saturating_add(w.saturating_sub(1));
    let y2 = ay.saturating_add(h.saturating_sub(1));
    let dx = if px < x1 {
        x1 - px
    } else if px > x2 {
        px - x2
    } else {
        0
    };
    let dy = if py < y1 {
        y1 - py
    } else if py > y2 {
        py - y2
    } else {
        0
    };
    dx.max(dy)
}

/// Classic docking cell on the footprint edge (not the anchor / not map 0,0).
fn docking_tile(ax: i32, ay: i32, w: i32, h: i32) -> (i32, i32) {
    (
        ax.saturating_add(w.saturating_sub(1)),
        ay.saturating_add(h / 2),
    )
}

/// Prefer reserved footprint; else rules Foundation; else classic table.
fn refinery_size(b: &Battle, rules: &Rules, id: u32, type_id: &str) -> (i32, i32) {
    if let Some(size) = b.structure_size(id) {
        return size;
    }
    rules
        .get(type_id)
        .map(super::factory::techno_foundation)
        .unwrap_or_else(|| super::factory::foundation_of(type_id, 2))
}

fn refinery_footprint_at(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    ax: i32,
    ay: i32,
    side: u8,
    miner_id: u32,
) -> (i32, i32) {
    let allowed = miner_dock_allow(rules, meta, miner_id);
    for unit in b.units() {
        if unit.x != ax || unit.y != ay {
            continue;
        }
        if !is_ready_mining_dock(b, rules, meta, unit, side, allowed) {
            continue;
        }
        let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        return refinery_size(b, rules, unit.id, type_id);
    }
    // GAREFN/NAREFN default when the living unit is momentarily missing from meta.
    (4, 3)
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
    miner.gather_resume_tick = None;
    miner.prefer_return = !miner.is_empty();
    miner.phase = Phase::Idle;
}

/// Miner `Dock=` as building techno indices; `None` = unrestricted.
fn miner_dock_allow<'a>(
    rules: &'a Rules,
    meta: &HashMap<u32, UnitMeta>,
    miner_id: u32,
) -> Option<&'a [u16]> {
    meta.get(&miner_id)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|type_id| rules.dock_allow_list(type_id))
}

/// Unified ready-dock gate for find / continue-lock / approach / settle.
/// Alive, finished buildup, same owner (not allies), refinery-capable type,
/// and miner Dock allow-list when present.
fn is_ready_mining_dock(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    unit: &Unit,
    owner_side: u8,
    allowed: Option<&[u16]>,
) -> bool {
    if unit.hp <= 0 || unit.side != owner_side {
        return false;
    }
    let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    if !is_refinery(type_id, rules) {
        return false;
    }
    // BuildStatus.Ready ↔ no in-progress buildup window.
    if b.buildup(unit.id).is_some() {
        return false;
    }
    // Miner Dock allow-list: missing/empty = unrestricted; present filters by building index.
    if let Some(allow) = allowed {
        let Some(building) = rules.get(type_id) else {
            return false;
        };
        if !allow.contains(&building.index) {
            return false;
        }
    }
    // TODO(compat): Warp-out active state not applied — no warped-out agent flag
    // is exposed on Battle here; gate when that state is available.
    true
}

fn find_refinery(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    side: u8,
    miner_id: u32,
) -> Option<(i32, i32)> {
    let allowed = miner_dock_allow(rules, meta, miner_id);
    let mut best: Option<(i32, i32, i32)> = None; // dist, rx, ry (anchor)
    for unit in b.units() {
        if !is_ready_mining_dock(b, rules, meta, unit, side, allowed) {
            continue;
        }
        let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let (fw, fh) = refinery_size(b, rules, unit.id, type_id);
        // Prefer closest by footprint edge so a 4x3 refinery is not judged from its anchor alone.
        let dist = dist_to_rect(x, y, unit.x, unit.y, fw, fh);
        let key = (dist, unit.x, unit.y);
        match best {
            None => best = Some(key),
            Some(cur) if key < cur => best = Some(key),
            _ => {}
        }
    }
    best.map(|(_, rx, ry)| (rx, ry))
}

fn refinery_still_valid(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    side: u8,
    miner_id: u32,
) -> bool {
    let allowed = miner_dock_allow(rules, meta, miner_id);
    b.units().iter().any(|unit| {
        unit.x == x && unit.y == y && is_ready_mining_dock(b, rules, meta, unit, side, allowed)
    })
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
    fn new_ignores_non_positive_and_merges_cells() {
        let h = Harvest::new(&[[1, 2, 3], [1, 2, 4], [5, 5, 0], [6, 6, -1]]);
        assert_eq!(h.ore.get(&(1, 2)).copied(), Some(7));
        assert!(!h.ore.contains_key(&(5, 5)));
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
        assert!(!harvest.ore.contains_key(&(3, 3)));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(2));
    }

    #[test]
    fn interrupt_pauses_then_allows_resume() {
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
        // Single-side Battle auto-wins at construction and freezes tick/orders.
        // Campaign disables that so RESUME_AFTER can elapse on the real clock.
        b.set_campaign(true);
        let mut harvest = Harvest::new(&[[4, 0, 10]]);
        let ore_at_interrupt = harvest.ore.get(&(4, 0)).copied();
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::MovingToOre)
        );
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));

        let t = b.tick_count();
        harvest.interrupt(&[1], t);
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Interrupted)
        );
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(
            harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Interrupted)
        );

        // Real tick advance: still paused just before the resume window ends.
        for step in 0..(RESUME_AFTER.saturating_sub(1)) {
            b.tick();
            assert_eq!(
                b.tick_count(),
                t + step + 1,
                "campaign must let battle ticks advance to RESUME_AFTER"
            );
            harvest.tick(&mut b, &rules, &meta);
            assert_eq!(
                harvest.miners.get(&1).map(|m| m.phase),
                Some(Phase::Interrupted),
                "must stay interrupted before RESUME_AFTER"
            );
            assert_eq!(
                harvest.ore.get(&(4, 0)).copied(),
                ore_at_interrupt,
                "must not mine while interrupted"
            );
            assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        }

        // Cross the pause window with a real battle tick, then harvest AI may resume.
        // On the resume tick the miner may already be on ore → Harvesting is valid.
        b.tick();
        assert_eq!(b.tick_count(), t + RESUME_AFTER);
        harvest.tick(&mut b, &rules, &meta);
        let phase = harvest.miners.get(&1).map(|m| m.phase);
        assert!(
            phase == Some(Phase::Idle)
                || phase == Some(Phase::MovingToOre)
                || phase == Some(Phase::Harvesting),
            "expected resume, got {phase:?}"
        );

        // Prove recovery is real: keep ticking until cargo/ore change from gathering.
        let mut gathered = false;
        for _ in 0..200 {
            let cargo = harvest.miners.get(&1).map(|m| m.cargo).unwrap_or(0);
            let ore_left = harvest.ore.get(&(4, 0)).copied().unwrap_or(0);
            if cargo > 0 || ore_left < ore_at_interrupt.unwrap_or(0) {
                gathered = true;
                break;
            }
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
        }
        assert!(
            gathered,
            "after RESUME_AFTER, harvester must resume real gathering"
        );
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
    fn pick_ore_is_deterministic_for_equal_distance() {
        let b = open_battle(vec![]);
        let h = Harvest::new(&[[5, 0, 1], [0, 5, 1], [3, 4, 1]]);
        // From origin, (3,4) and (5,0)/(0,5) — chebyshev 4 vs 5; prefer (3,4).
        assert_eq!(h.pick_ore(&b, 0, 0, None), Some((3, 4)));
        // Equal dist (5,0) vs (0,5): lower x wins.
        let h2 = Harvest::new(&[[5, 0, 1], [0, 5, 1]]);
        assert_eq!(h2.pick_ore(&b, 0, 0, None), Some((0, 5)));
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
        let stock_before: i32 = gather_harvest.ore.values().copied().sum();
        gather_harvest.tick(&mut b_gather, &rules, &meta);
        assert_eq!(
            gather_harvest.miners.get(&1).map(|m| m.phase),
            Some(Phase::Harvesting)
        );
        assert_eq!(gather_harvest.miners.get(&1).map(|m| m.cargo), Some(1));
        assert_eq!(gather_harvest.ore.get(&(28, 3)).copied(), Some(39));
        assert_eq!(
            gather_harvest.ore.get(&(28, 2)).copied(),
            Some(50),
            "must not drain pad ore without standing on it"
        );
        let cargo = i32::try_from(gather_harvest.miners[&1].cargo).unwrap();
        let stock_after: i32 = gather_harvest.ore.values().copied().sum();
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
        let before = harvest.ore.get(&(5, 5)).copied();

        harvest.tick(&mut b, &rules, &meta);
        harvest.tick(&mut b, &rules, &meta);

        assert!(harvest.miners.contains_key(&1));
        assert!(
            !harvest.miners.contains_key(&10),
            "player tick must not register enemy miners"
        );
        assert_eq!(
            harvest.ore.get(&(5, 5)).copied(),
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
        assert_eq!(harvest.ore.get(&(2, 2)).copied(), Some(1));
        assert_eq!(harvest.ore.get(&(8, 8)).copied(), Some(2));

        // One player/enemy pair per battle frame — no same-tick double drive.
        harvest.tick(&mut b, &rules, &meta);
        enemy_income_total =
            enemy_income_total.saturating_add(harvest.tick_enemy(&mut b, &rules, &meta));
        harvest.tick(&mut b, &rules, &meta);
        enemy_income_total =
            enemy_income_total.saturating_add(harvest.tick_enemy(&mut b, &rules, &meta));

        assert_eq!(harvest.depleted(), vec![[2, 2], [8, 8]]);
        assert!(!harvest.ore.contains_key(&(2, 2)));
        assert!(!harvest.ore.contains_key(&(8, 8)));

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
        assert!(!harvest.ore.contains_key(&(4, 4)));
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
        assert!(h.gems.contains(&(1, 1)));
        assert!(h.gems.contains(&(3, 3)));
        assert!(!h.gems.contains(&(2, 2)));
        assert!(!h.gems.contains(&(9, 9)));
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
        assert_eq!(harvest.ore.get(&(7, 7)).copied(), Some(5));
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
        let stock_after = harvest.ore.get(&(8, 8)).copied();

        // Same tick / short gap: no second portion.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(1));
        assert_eq!(harvest.ore.get(&(8, 8)).copied(), stock_after);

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
        let dist = chebyshev(10, 3, dock.0, dock.1);
        assert_eq!(dist, 5, "precondition: exactly max_recall");

        // Occupied landing cell → recall fails; miner stays put this frame.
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
        assert_eq!(pos, Some((10, 3)), "occupied land keeps normal drive path");

        // Free landing: rebuild without the blocker at (6,3).
        let mut b2 = open_battle(vec![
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
        assert_eq!(harvest.ore.get(&(4, 4)).copied(), Some(2));
        assert_eq!(harvest.ore.get(&(6, 6)).copied(), Some(2));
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

    /// Map ore: data=3 / price=20 → frames 2,1,0,gone at real +16 gaps; cargo 60.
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
        assert_eq!(harvest.ore.get(&(5, 5)).copied(), Some(4));
        assert_eq!(harvest.map_prices.get(&(5, 5)).copied(), Some(20));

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
        assert_eq!(gather_at.len(), 4);
        for w in gather_at.windows(2) {
            assert_eq!(
                w[1].saturating_sub(w[0]),
                MAP_GATHER_GAP,
                "gather ticks {gather_at:?}"
            );
        }
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(60));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(3));
        assert!(!harvest.ore.contains_key(&(5, 5)));
        assert!(!harvest.map_prices.contains_key(&(5, 5)));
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
        assert_eq!(harvest.ore.get(&(4, 4)).copied(), Some(1));

        harvest.tick(&mut b, &rules, &meta);
        let mut updates = Vec::new();
        harvest.drain_ore_updates(|x, y, frame| updates.push((x, y, frame)));
        assert_eq!(updates, vec![(4, 4, None)]);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(0));
        assert_eq!(harvest.miners.get(&1).map(|m| m.loads), Some(0));
        assert!(!harvest.ore.contains_key(&(4, 4)));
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

        harvest.tick(&mut b, &rules, &meta);
        let mut first = Vec::new();
        harvest.drain_ore_updates(|x, y, frame| first.push((x, y, frame)));
        assert_eq!(first, vec![(2, 2, Some(0))]);
        let first_tick = b.tick_count();

        // Real +16 wait: second shovel on same pad clears it.
        let mut second = Vec::new();
        let mut guard = 0u32;
        while second.is_empty() && guard < 64 {
            guard += 1;
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            harvest.drain_ore_updates(|x, y, frame| second.push((x, y, frame)));
        }
        assert_eq!(second, vec![(2, 2, None)]);
        assert_eq!(b.tick_count().saturating_sub(first_tick), MAP_GATHER_GAP);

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

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.ore.get(&(5, 5)).copied(), Some(3));
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(20));

        let mut income = [0u32; 256];
        if let Some(miner) = harvest.miners.get_mut(&10) {
            miner.last_gather_tick = None;
            miner.phase = Phase::Harvesting;
        }
        harvest.tick_opponents(&mut b, &rules, &meta, &mut income);
        assert_eq!(harvest.ore.get(&(5, 5)).copied(), Some(2));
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

        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));
        let first_tick = b.tick_count();

        // Same tick: no second load / no ledger grant.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(b.credits(), before);
        assert_eq!(harvest.miners.get(&1).map(|m| m.cargo), Some(25));

        for _ in 0..(MAP_GATHER_GAP.saturating_sub(1)) {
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
        assert_eq!(b.tick_count().saturating_sub(first_tick), MAP_GATHER_GAP);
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
        assert_eq!(harvest.ore.get(&(3, 3)).copied(), Some(5));
        assert_eq!(harvest.ore.get(&(7, 7)).copied(), Some(3));
        assert!(!harvest.map_prices.contains_key(&(3, 3)));

        // Standing on the JSON cell: gather must not publish map-ore dirty events.
        harvest.tick(&mut b, &rules, &meta);
        assert_eq!(harvest.ore.get(&(3, 3)).copied(), Some(4));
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
        let chosen = find_refinery(&b, &rules, &meta, 6, 3, SIDE_PLAYER, 1);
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
            find_refinery(&b, &rules, &meta, 6, 3, SIDE_PLAYER, 1).is_none(),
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
}
