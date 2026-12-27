//! Slave miner masters (YAREFN / SMIN) and crew harvest → deposit cycle.
//!
//! Deployed buildings with Enslaves + SlavesNumber>0 drive infantry nodes.
//! Mobile masters complete a field search, drive, then unfold through the normal deploy order.
//! Spawning needs session `UnitMeta` + `next_id` via [`LiveBattle`].
//!
//! Depositing workers live in depot slots outside the active unit roster.
//! Master death / sale calls FreeSlaves: stop crew and detach from the yard.
//! A living field worker joins the liberating house or becomes neutral.
//!
//! Hot path: unit id binary search, slave→master index, radial ore rings
//! (no per-slave full ore-table walk), type checks without Enslaves clones.

use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_PLAYER, Unit};

use super::super::VisionState;
use super::super::live::LiveBattle;
use super::super::{Battle, Rules, UnitMeta, advance_next_id, configure_techno, unit_by_sorted_id};
use super::ore::{OreField, ResourceKind};

/// Default reload frames when ability ReloadRate is unset.
const DEFAULT_RELOAD: u32 = 60;
/// Default dig wait when HarvestRate is 0.
const DEFAULT_HARVEST_RATE: u32 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlavePhase {
    Idle,
    MovingToOre,
    Harvesting,
    Returning,
    Reloading,
}

#[derive(Clone, Debug)]
struct SlaveNode {
    unit_id: u32,
    phase: SlavePhase,
    reload_left: u32,
    dig_left: u32,
    cargo: u32,
    ore_loads: u32,
    gem_loads: u32,
    capacity: u32,
    harvest_rate: u32,
    patch: Option<(i32, i32)>,
    shelved: bool,
}

#[derive(Clone, Debug)]
struct Master {
    side: u8,
    slave_type: String,
    slaves_number: u8,
    regen_rate: u32,
    reload_rate: u32,
    nodes: Vec<SlaveNode>,
    regen_at: Vec<u32>,
    initialized: bool,
    guard_elapsed: u32,
    pending_hunt: bool,
    parking: Option<(i32, i32)>,
    morph_ready: bool,
}

/// What the crews share during one economy pass.
pub(super) struct OrePass<'a> {
    pub field: &'a mut OreField,
    pub docks: &'a super::DockBook,
    pub income: super::OreIncome<'a>,
    /// What the player has explored.
    pub vision: Option<&'a VisionState>,
}

impl<'a> OrePass<'a> {
    fn deposit(&mut self, b: &mut Battle, rules: &Rules, master: &Unit, raw: u32) {
        let amount = self
            .docks
            .settle_purifiers(rules, master.side, master.id, raw);
        self.income.credit(b, master.id, master.side, amount);
    }

    /// Computer houses do not use the human seat's exploration plane.
    fn sight_of(&self, side: u8) -> Option<&'a VisionState> {
        self.vision.filter(|_| side == SIDE_PLAYER)
    }
}

/// Per-session slave-miner managers keyed by master unit id.
///
/// Hot path reuses [`Self::slave_of`] and [`Self::scratch_ids`]: interrupt /
/// reap / tick never walk the full unit roster to find a slave's master.
#[derive(Clone, Debug, Default)]
pub(super) struct SlaveYard {
    masters: BTreeMap<u32, Master>,
    /// Slave unit id → master id (O(log) locate; no full-yard walk).
    slave_of: BTreeMap<u32, u32>,
    /// Reused id scratch (dead masters / tick order).
    scratch_ids: Vec<u32>,
}

impl SlaveYard {
    /// Drop masters / nodes whose units died; free crew on master loss; queue regen for lost crew.
    pub(super) fn reap(&mut self, b: &mut Battle, tick: u32) {
        self.scratch_ids.clear();
        {
            let units = b.units();
            for (&master_id, master) in self.masters.iter_mut() {
                let alive = matches!(
                    unit_by_sorted_id(units, master_id),
                    Some(u) if u.hp > 0
                );
                if !alive {
                    self.scratch_ids.push(master_id);
                    continue;
                }
                let mut lost = 0u8;
                master.nodes.retain(|node| {
                    let ok = (node.shelved && b.is_carried(node.unit_id))
                        || matches!(
                            unit_by_sorted_id(units, node.unit_id),
                            Some(u) if u.hp > 0
                        );
                    if !ok {
                        self.slave_of.remove(&node.unit_id);
                        lost = lost.saturating_add(1);
                    }
                    ok
                });
                for _ in 0..lost {
                    master
                        .regen_at
                        .push(tick.saturating_add(master.regen_rate.max(1)));
                }
            }
        }
        while let Some(id) = self.scratch_ids.pop() {
            // SlaveManager FreeSlaves: detach crew before dropping the master entry.
            self.free_slaves(b, id);
        }
    }

    /// Sale / morph-unspawn path: release living crew from master control.
    pub(super) fn release_master(&mut self, b: &mut Battle, master_id: u32) {
        self.free_slaves(b, master_id);
    }

    /// FreeSlaves: last node first — stop, clear cargo, drop slaveOwner bookkeeping.
    fn free_slaves(&mut self, b: &mut Battle, master_id: u32) {
        let Some(mut master) = self.masters.remove(&master_id) else {
            return;
        };
        let (side, owner) = b.retire_worker_depot_owner(master_id);
        while let Some(node) = master.nodes.pop() {
            self.slave_of.remove(&node.unit_id);
            if !node.shelved {
                b.free_worker_to(node.unit_id, side, owner);
            }
        }
    }

    /// Reconcile against the live, id-ordered master subset. A type change
    /// detaches its old crew even if the master id is still present.
    pub(super) fn sync(&mut self, b: &Battle, rules: &Rules, roster: &super::Roster) {
        self.scratch_ids.clear();
        for &(slot, role) in &roster.rows {
            if !role.master {
                continue;
            }
            let unit = &b.units()[slot];
            self.scratch_ids.push(unit.id);
            match self.masters.entry(unit.id) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let Some(spec) = slave_master_spec(rules, role.index) else {
                        continue;
                    };
                    // Area Guard requests a parking search on its first visit.
                    // A regular Guard only wakes after SlaveMinerKickFrameDelay.
                    let area_search = unit.kind == KIND_TANK
                        && b.recruit_mission(unit.id, false)
                            == Some(rera21_sim::battle::RecruitMission::AreaGuard);
                    slot.insert(Master {
                        side: unit.side,
                        slave_type: spec.slave_type,
                        slaves_number: spec.slaves_number,
                        regen_rate: spec.regen_rate,
                        reload_rate: spec.reload_rate,
                        nodes: Vec::new(),
                        regen_at: Vec::new(),
                        initialized: false,
                        guard_elapsed: if area_search {
                            rules.general.slave_miner.kick_frame_delay
                        } else {
                            0
                        },
                        // Seed the automatic search only when the product enters
                        // the yard. An intervening player order can then cancel it.
                        pending_hunt: unit.kind == KIND_TANK && b.awaiting_factory_exit(unit.id),
                        parking: None,
                        morph_ready: false,
                    });
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().side = unit.side;
                }
            }
        }
        // Every live master above has already been inserted or updated.
        if self.scratch_ids.len() != self.masters.len() {
            self.masters.retain(|id, master| {
                if self.scratch_ids.binary_search(id).is_ok() {
                    return true;
                }
                for node in &master.nodes {
                    self.slave_of.remove(&node.unit_id);
                }
                false
            });
        }
    }

    #[cfg(test)]
    pub(super) fn is_master(&self, id: u32) -> bool {
        self.masters.contains_key(&id)
    }

    pub(super) fn animation(&self, id: u32) -> Option<(bool, u32)> {
        let master = self.masters.get(self.slave_of.get(&id)?)?;
        let node = master
            .nodes
            .iter()
            .find(|n| n.unit_id == id && !n.shelved)?;
        match node.phase {
            SlavePhase::Harvesting => {
                Some((false, node.harvest_rate.saturating_sub(node.dig_left)))
            }
            SlavePhase::Returning if node.cargo > 0 => Some((true, 0)),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn is_slave_unit(&self, id: u32) -> bool {
        self.slave_of.contains_key(&id)
    }

    /// Interrupt slave crew (and vehicle hunt) for player orders.
    /// Does not issue Battle::stop — caller already cancelled unit orders.
    pub(super) fn interrupt(&mut self, ids: &[u32]) {
        for &id in ids {
            if let Some(master) = self.masters.get_mut(&id) {
                master.pending_hunt = false;
                master.parking = None;
                master.morph_ready = false;
                master.guard_elapsed = 0;
            }
            let Some(&master_id) = self.slave_of.get(&id) else {
                continue;
            };
            let Some(master) = self.masters.get_mut(&master_id) else {
                continue;
            };
            for node in master.nodes.iter_mut() {
                if node.unit_id != id || node.shelved {
                    continue;
                }
                node.phase = SlavePhase::Idle;
                node.dig_left = 0;
            }
        }
    }

    /// Commit in unit-id order after harvest visits. A route is a request,
    /// never a reservation. Occupancy is checked again at the final pivot.
    pub(super) fn flush_morphs(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        factory: &mut super::super::factory::Factory,
        meta: &mut HashMap<u32, UnitMeta>,
    ) {
        for (&id, master) in &mut self.masters {
            if !std::mem::take(&mut master.morph_ready) {
                continue;
            }
            let packing = unit_by_sorted_id(b.units(), id).is_some_and(|u| u.kind == KIND_BASE);
            let accepted = super::super::deploy::morph_crew(b, rules, factory, meta, id);
            master.pending_hunt = packing && accepted;
            master.parking = None;
            master.guard_elapsed = 0;
        }
    }

    /// Economy pass that may spawn / regenerate crew via session id allocator.
    pub(super) fn tick_spawn(&mut self, live: &mut LiveBattle<'_>, pass: &mut OrePass<'_>) {
        let tick = live.battle.tick_count();
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.masters.keys().copied());
        for i in 0..self.scratch_ids.len() {
            let master_id = self.scratch_ids[i];
            self.ensure_crew(live, master_id, tick);
            self.tick_master(live.battle, live.rules, live.meta, pass, master_id);
        }
    }

    fn tick_master(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        pass: &mut OrePass<'_>,
        master_id: u32,
    ) {
        let Some(unit) = unit_by_sorted_id(b.units(), master_id).copied() else {
            return;
        };
        if unit.hp <= 0 {
            return;
        }
        let Some(type_id) = meta.get(&master_id).and_then(|m| m.type_id.as_deref()) else {
            return;
        };
        if !is_slave_master_type(rules, type_id) {
            return;
        }

        if unit.kind == KIND_TANK {
            let foundation = rules
                .get(type_id)
                .and_then(|from| rules.get(&from.deploys_into))
                .map(super::super::factory::techno_foundation);
            self.tick_vehicle(b, rules, pass, &unit, foundation);
            return;
        }

        if unit.kind == KIND_BASE && b.buildup(master_id).is_some() {
            return;
        }

        let config = &rules.general.slave_miner;
        let vision = pass.sight_of(unit.side);
        let Some(master) = self.masters.get_mut(&master_id) else {
            return;
        };
        if !master.nodes.is_empty()
            && !b.worker_order_active(master_id)
            && !b.is_controlled(master_id)
            && rules
                .get(type_id)
                .is_some_and(|t| !t.undeploys_into.is_empty())
            && find_ore_in_radius(
                pass.field,
                vision,
                unit.x,
                unit.y,
                i32::from(config.short_scan),
            )
            .is_none()
            && let Some(ore) = find_ore_in_radius(
                pass.field,
                vision,
                unit.x,
                unit.y,
                i32::from(config.long_scan),
            )
            && let Some(size) = b.structure_size(master_id)
            && let Some(spot) = parking_cell(
                b,
                pass.field,
                &unit,
                ore,
                size,
                i32::from(config.short_scan),
            )
            && distance(spot, ore) + i32::from(config.scan_correction)
                < distance((unit.x, unit.y), ore)
        {
            master.morph_ready = true;
            return;
        }

        let node_count = self
            .masters
            .get(&master_id)
            .map(|m| m.nodes.len())
            .unwrap_or(0);
        for ni in 0..node_count {
            self.tick_node(b, rules, pass, &unit, ni);
        }
    }

    fn ensure_crew(&mut self, live: &mut LiveBattle<'_>, master_id: u32, tick: u32) {
        let Some(mu) = unit_by_sorted_id(live.battle.units(), master_id).copied() else {
            return;
        };
        if mu.kind != KIND_BASE || mu.hp <= 0 || live.battle.buildup(master_id).is_some() {
            return;
        }
        // Initial fill — one spawn per borrow so slave_of can update.
        let need_init = self.masters.get(&master_id).is_some_and(|m| !m.initialized);
        if need_init {
            live.battle.watch_worker_depot(master_id);
            loop {
                let spawned = {
                    let Some(master) = self.masters.get_mut(&master_id) else {
                        break;
                    };
                    if master.nodes.len() + master.regen_at.len()
                        >= usize::from(master.slaves_number)
                    {
                        master.initialized = true;
                        break;
                    }
                    spawn_slave(live, master, &mu)
                };
                let Some(id) = spawned else {
                    break;
                };
                self.slave_of.insert(id, master_id);
            }
        }
        // Retain expired regeneration slots while the exit is obstructed.
        while let Some(master) = self.masters.get_mut(&master_id) {
            if master.regen_at.first().is_none_or(|&at| tick < at)
                || master.nodes.len() >= usize::from(master.slaves_number)
            {
                break;
            }
            let Some(id) = spawn_slave(live, master, &mu) else {
                break;
            };
            master.regen_at.remove(0);
            self.slave_of.insert(id, master_id);
        }
    }

    fn tick_vehicle(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        pass: &mut OrePass<'_>,
        unit: &Unit,
        foundation: Option<(i32, i32)>,
    ) {
        let master_id = unit.id;
        let Some(master) = self.masters.get_mut(&master_id) else {
            return;
        };
        let mx = unit.x;
        let my = unit.y;
        for node in master.nodes.iter_mut() {
            if node.shelved {
                continue;
            }
            let Some(su) = unit_by_sorted_id(b.units(), node.unit_id).copied() else {
                continue;
            };
            if chebyshev(su.x, su.y, mx, my) <= 1 && b.store_worker(master_id, node.unit_id) {
                let value = settle_slave_cargo(rules, node.ore_loads, node.gem_loads, node.cargo);
                pass.deposit(b, rules, unit, value);
                node.cargo = 0;
                node.ore_loads = 0;
                node.gem_loads = 0;
                node.shelved = true;
                node.phase = SlavePhase::Reloading;
                node.reload_left = 0;
                continue;
            }
            node.phase = SlavePhase::Returning;
            if !b.worker_move_active(node.unit_id, true) {
                issue_move(b, unit.side, node.unit_id, mx, my);
            }
        }

        if b.awaiting_factory_exit(master_id)
            || b.worker_order_active(master_id)
            || b.is_controlled(master_id)
        {
            return;
        }
        if let Some(spot) = master.parking.take() {
            master.morph_ready = (mx, my) == spot;
            return;
        }
        let Some(size) = foundation else {
            return;
        };
        let config = &rules.general.slave_miner;
        let scan = std::mem::take(&mut master.pending_hunt);
        if !scan && master.guard_elapsed < config.kick_frame_delay {
            master.guard_elapsed += 1;
            return;
        }
        let short = i32::from(config.short_scan);
        let radius = if !scan && unit.side == SIDE_PLAYER {
            short
        } else {
            i32::from(config.long_scan)
        };
        master.guard_elapsed = 0;
        let Some(ore) = find_ore_in_radius(pass.field, pass.sight_of(unit.side), mx, my, radius)
        else {
            return;
        };
        // A fresh delivery can unfold on the apron beside a nearby field.
        // Guard wakes into a new parking mission even within working range.
        if scan
            && chebyshev(mx, my, ore.0, ore.1) <= short
            && b.can_unfold(unit.side, master_id, size.0, size.1)
        {
            master.morph_ready = true;
            return;
        }
        let Some(spot) = parking_cell(b, pass.field, unit, ore, size, short) else {
            return;
        };
        if (mx, my) == spot {
            master.morph_ready = true;
        } else {
            issue_move(b, unit.side, master_id, spot.0, spot.1);
            master.parking = Some(spot);
        }
    }

    fn tick_node(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        pass: &mut OrePass<'_>,
        master_unit: &Unit,
        ni: usize,
    ) {
        let master_id = master_unit.id;
        let scan = rules.general.slave_miner.slave_scan;
        let snap = {
            let Some(master) = self.masters.get(&master_id) else {
                return;
            };
            let Some(node) = master.nodes.get(ni) else {
                return;
            };
            NodeSnap {
                side: master.side,
                reload_rate: master.reload_rate,
                slave_id: node.unit_id,
                phase: node.phase,
                shelved: node.shelved,
                dig: node.dig_left,
                cargo: node.cargo,
                cap: node.capacity,
                rate: node.harvest_rate,
                ore_l: node.ore_loads,
                gem_l: node.gem_loads,
            }
        };

        if snap.shelved {
            let Some(master) = self.masters.get_mut(&master_id) else {
                return;
            };
            let Some(node) = master.nodes.get_mut(ni) else {
                return;
            };
            if node.reload_left > 0 {
                node.reload_left -= 1;
                return;
            }
            let spawn = find_spawn_cell(b, master_unit.x, master_unit.y, 2, 2);
            if let Some((sx, sy)) = spawn
                && b.release_worker(master_id, snap.slave_id, sx, sy)
            {
                node.shelved = false;
                node.phase = SlavePhase::Idle;
            }
            return;
        }

        let Some(su) = unit_by_sorted_id(b.units(), snap.slave_id).copied() else {
            return;
        };
        if su.hp <= 0 {
            return;
        }

        match snap.phase {
            SlavePhase::Reloading => {
                if let Some(master) = self.masters.get_mut(&master_id)
                    && let Some(node) = master.nodes.get_mut(ni)
                {
                    node.phase = SlavePhase::Idle;
                }
            }
            SlavePhase::Returning => {
                if is_at_deposit(b, master_unit, su.x, su.y)
                    && b.store_worker(master_id, snap.slave_id)
                {
                    let gained = settle_slave_cargo(rules, snap.ore_l, snap.gem_l, snap.cargo);
                    pass.deposit(b, rules, master_unit, gained);
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.cargo = 0;
                        node.ore_loads = 0;
                        node.gem_loads = 0;
                        node.shelved = true;
                        node.phase = SlavePhase::Reloading;
                        node.reload_left = snap.reload_rate.max(1);
                    }
                } else if !b.worker_move_active(snap.slave_id, true) {
                    let (dx, dy) = deposit_cell(b, master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                }
            }
            SlavePhase::Idle | SlavePhase::MovingToOre => {
                if snap.cargo >= snap.cap && snap.cap > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.phase = SlavePhase::Returning;
                    }
                    let (dx, dy) = deposit_cell(b, master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                    return;
                }
                if snap.phase == SlavePhase::MovingToOre
                    && b.worker_move_active(snap.slave_id, true)
                {
                    return;
                }
                let crew = &self.masters[&master_id].nodes;
                let vision = pass.sight_of(master_unit.side);
                let reserved = |x: i32, y: i32| {
                    crew.iter().any(|other| {
                        other.unit_id != su.id
                            && !other.shelved
                            && matches!(
                                other.phase,
                                SlavePhase::MovingToOre | SlavePhase::Harvesting
                            )
                            && other.patch == Some((x, y))
                    })
                };
                let ore = if pass.field.stock((su.x, su.y)) > 0 && !reserved(su.x, su.y) {
                    Some((su.x, su.y))
                } else {
                    pass.field.scan(
                        (master_unit.x, master_unit.y),
                        scan.saturating_add(1),
                        Some((master_unit.x, master_unit.y)),
                        |x, y| {
                            vision.is_none_or(|v| v.is_explored(x, y))
                                && b.mineral_occupant(x, y).is_none()
                                && !reserved(x, y)
                        },
                    )
                };
                let Some((ox, oy)) = ore else {
                    if snap.cargo > 0
                        && let Some(master) = self.masters.get_mut(&master_id)
                    {
                        master.nodes[ni].phase = SlavePhase::Returning;
                    }
                    return;
                };
                if su.x == ox && su.y == oy {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.patch = Some((ox, oy));
                        node.phase = SlavePhase::Harvesting;
                        node.dig_left = snap.rate.max(1);
                    }
                } else {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.patch = Some((ox, oy));
                        node.phase = SlavePhase::MovingToOre;
                    }
                    issue_move(b, snap.side, snap.slave_id, ox, oy);
                }
            }
            SlavePhase::Harvesting => {
                if snap.cargo >= snap.cap && snap.cap > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.phase = SlavePhase::Returning;
                        node.dig_left = 0;
                    }
                    let (dx, dy) = deposit_cell(b, master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                    return;
                }
                if snap.dig > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.dig_left = snap.dig - 1;
                    }
                    return;
                }
                let pos = (su.x, su.y);
                let stock = pass.field.stock(pos);
                if stock <= 0 {
                    if let Some(master) = self.masters.get_mut(&master_id)
                        && let Some(node) = master.nodes.get_mut(ni)
                    {
                        node.phase = SlavePhase::Idle;
                    }
                    return;
                }
                let kind = pass.field.kind_at(pos);
                let price = pass.field.cell_price(rules.ore_value, rules.gem_value, pos);
                let took = if pass.field.map_prices.contains_key(&pos) {
                    match pass.field.take_map_action(b, pos) {
                        Some((true, _)) => price,
                        _ => 0,
                    }
                } else {
                    pass.field.take_stock(b, pos, price.max(1) as i32) as u32
                };
                if let Some(master) = self.masters.get_mut(&master_id)
                    && let Some(node) = master.nodes.get_mut(ni)
                {
                    if took > 0 {
                        match kind {
                            ResourceKind::Gem => {
                                node.gem_loads = node.gem_loads.saturating_add(1);
                            }
                            ResourceKind::Ore => {
                                node.ore_loads = node.ore_loads.saturating_add(1);
                            }
                        }
                        // cargo tracks portion count toward capacity.
                        node.cargo = node.ore_loads.saturating_add(node.gem_loads);
                        let _ = took;
                    }
                    if node.cargo >= node.capacity && node.capacity > 0 {
                        node.phase = SlavePhase::Returning;
                        node.dig_left = 0;
                    } else {
                        node.dig_left = node.harvest_rate.max(1);
                    }
                }
            }
        }
    }
}

struct NodeSnap {
    side: u8,
    reload_rate: u32,
    slave_id: u32,
    phase: SlavePhase,
    shelved: bool,
    dig: u32,
    cargo: u32,
    cap: u32,
    rate: u32,
    ore_l: u32,
    gem_l: u32,
}

struct MasterSpec {
    slave_type: String,
    slaves_number: u8,
    regen_rate: u32,
    reload_rate: u32,
}

fn slave_master_spec(rules: &Rules, index: u16) -> Option<MasterSpec> {
    let ability = rules.abilities(index)?;
    if ability.enslaves.is_empty() || ability.slaves_number == 0 {
        return None;
    }
    Some(MasterSpec {
        slave_type: ability.enslaves.clone(),
        slaves_number: ability.slaves_number,
        regen_rate: u32::from(ability.slave_regen_rate),
        reload_rate: if ability.slave_reload_rate > 0 {
            u32::from(ability.slave_reload_rate)
        } else {
            DEFAULT_RELOAD
        },
    })
}

/// True when the type is a slave-miner master (exclude from standard HARV loop).
/// Hot-path safe: no Enslaves string clone.
pub(super) fn is_slave_master_type(rules: &Rules, type_id: &str) -> bool {
    let Some(techno) = rules.get(type_id) else {
        return false;
    };
    let Some(ability) = rules.abilities(techno.index) else {
        return false;
    };
    !ability.enslaves.is_empty() && ability.slaves_number > 0
}

fn spawn_slave(live: &mut LiveBattle<'_>, master: &mut Master, master_unit: &Unit) -> Option<u32> {
    let rules = live.rules;
    let techno = rules.get(&master.slave_type)?;
    if !advance_next_id(live.battle, live.meta, live.next_id) {
        return None;
    }
    let id = *live.next_id;
    let hp = techno.strength.max(1);
    let (sx, sy) = find_spawn_cell(live.battle, master_unit.x, master_unit.y, 2, 2)?;
    let unit = Unit {
        id,
        side: master.side,
        x: sx,
        y: sy,
        hp,
        kind: KIND_INFANTRY,
    };
    if !live.battle.reinforce_as(unit, techno.mobility) {
        return None;
    }
    live.meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(live.battle, id, techno);
    live.battle.set_worker(id, true);
    if let Some(slot) = live.battle.mission_house(master_unit.id) {
        live.battle.assign_mission_house(id, slot);
    }
    *live.next_id = live.next_id.saturating_add(1);

    let ability = rules.abilities(techno.index);
    let capacity = ability.map(|a| a.storage.max(1)).unwrap_or(1);
    let harvest_rate = ability
        .map(|a| u32::from(a.harvest_rate).max(1))
        .unwrap_or(DEFAULT_HARVEST_RATE);

    master.nodes.push(SlaveNode {
        unit_id: id,
        phase: SlavePhase::Idle,
        reload_left: 0,
        dig_left: 0,
        cargo: 0,
        ore_loads: 0,
        gem_loads: 0,
        capacity,
        harvest_rate,
        patch: None,
        shelved: false,
    });
    Some(id)
}

fn find_spawn_cell(b: &Battle, ax: i32, ay: i32, fw: i32, fh: i32) -> Option<(i32, i32)> {
    // Prefer the loading ramp at the near corner. Extra workers fan
    // out from this exit only while the adjacent cells are occupied.
    for (x, y) in [
        (ax + fw, ay + fh),
        (ax + fw, ay + fh - 1),
        (ax + fw - 1, ay + fh),
    ] {
        if b.can_place(x, y, 1, 1) {
            return Some((x, y));
        }
    }
    for radius in 1i32..=3 {
        for oy in -radius..=radius {
            for ox in -radius..=radius {
                if ox.abs() != radius && oy.abs() != radius {
                    continue;
                }
                let tx = ax.saturating_add(ox);
                let ty = ay.saturating_add(oy);
                if tx >= ax && ty >= ay && tx < ax.saturating_add(fw) && ty < ay.saturating_add(fh)
                {
                    continue;
                }
                if !b.power_in_bounds(tx, ty) {
                    continue;
                }
                // Occupancy via can_place — no per-cell full roster scan.
                if b.can_place(tx, ty, 1, 1) {
                    return Some((tx, ty));
                }
            }
        }
    }
    None
}

/// Use the same sparse column index, value comparison and deterministic
/// ring order as a conventional miner. The slave scan includes its boundary.
fn find_ore_in_radius(
    field: &OreField,
    vision: Option<&VisionState>,
    ox: i32,
    oy: i32,
    radius: i32,
) -> Option<(i32, i32)> {
    field.scan(
        (ox, oy),
        u16::try_from(radius).ok()?.saturating_add(1),
        None,
        |x, y| vision.is_none_or(|v| v.is_explored(x, y)),
    )
}

fn distance(a: (i32, i32), b: (i32, i32)) -> i32 {
    (i64::from(a.0 - b.0).pow(2) + i64::from(a.1 - b.1).pow(2)).isqrt() as i32
}

/// Probe the real building footprint, including decorations, minerals and
/// the mover's connected land. A depot beyond the working radius would
/// immediately request another relocation.
fn parking_cell(
    b: &mut Battle,
    field: &OreField,
    mover: &Unit,
    (ox, oy): (i32, i32),
    (w, h): (i32, i32),
    radius: i32,
) -> Option<(i32, i32)> {
    let island = b.island_id(mover.x, mover.y, false, mover.id);
    let (dx, dy) = Battle::deployment_pivot(w, h);
    for r in 1..=radius {
        // Within a ring the closest foundation origin wins, retaining
        // traversal order on ties. Scan edge midpoints before corners.
        for step in 0..=r {
            for delta in [-step, step]
                .into_iter()
                .take(if step == 0 { 1 } else { 2 })
            {
                let candidates = [
                    (ox + delta, oy - r),
                    (ox + delta, oy + r),
                    (ox - r, oy + delta),
                    (ox + r, oy + delta),
                ];
                for &(cx, cy) in &candidates[..if step == r { 2 } else { 4 }] {
                    if cx < 0 || cy < 0 {
                        continue;
                    }
                    let mut clear = true;
                    'rows: for y in cy..cy + h {
                        for x in cx..cx + w {
                            // The parking search needs an empty footprint, including
                            // the cell the truck still occupies. Only the later
                            // unfold operation may replace the truck in place.
                            if field.stock((x, y)) > 0
                                || !b.placement_cell_clear(x, y, false, |_| true)
                                || (island.is_some()
                                    && b.island_id(x, y, false, mover.id) != island)
                            {
                                clear = false;
                                break 'rows;
                            }
                        }
                    }
                    if clear {
                        return Some((cx + dx, cy + dy));
                    }
                }
            }
        }
    }
    None
}

fn deposit_center(b: &Battle, master: &Unit) -> (i32, i32) {
    let (w, h) = b.structure_size(master.id).unwrap_or((1, 1));
    (master.x + w - 1, master.y + h / 2)
}

fn deposit_cell(b: &Battle, master: &Unit) -> (i32, i32) {
    let (x, y) = deposit_center(b, master);
    [(x, y), (x, y - 1), (x + 1, y), (x, y + 1), (x - 1, y)]
        .into_iter()
        .find(|&(x, y)| b.can_place(x, y, 1, 1))
        .unwrap_or((x, y))
}

fn is_at_deposit(b: &Battle, master: &Unit, x: i32, y: i32) -> bool {
    let (dx, dy) = deposit_center(b, master);
    x.abs_diff(dx) + y.abs_diff(dy) <= 1
}

fn settle_slave_cargo(rules: &Rules, ore_loads: u32, gem_loads: u32, cargo: u32) -> u32 {
    if ore_loads == 0 && gem_loads == 0 {
        return cargo;
    }
    let mut total = 0u32;
    if ore_loads > 0 {
        total = total.saturating_add(ore_loads.saturating_mul(rules.ore_value));
    }
    if gem_loads > 0 {
        total = total.saturating_add(gem_loads.saturating_mul(rules.gem_value));
    }
    total
}

fn issue_move(b: &mut Battle, side: u8, id: u32, x: i32, y: i32) {
    if side == SIDE_PLAYER {
        b.move_to(&[id], x, y);
    } else {
        b.move_computer_worker(side, id, x, y);
    }
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::harvest::Harvest;
    use crate::rules::Sections;
    use rera21_sim::battle::{MOBILITY_LAND, SIDE_ENEMY};

    fn mobile_depot(side: u8, produced: bool) -> (Battle, Rules, HashMap<u32, UnitMeta>, Harvest) {
        let rules = Rules::new(&Sections::from([
            (
                "General".into(),
                vec![
                    ("SlaveMinerShortScan".into(), "3".into()),
                    ("SlaveMinerLongScan".into(), "20".into()),
                    ("SlaveMinerKickFrameDelay".into(), "1".into()),
                ],
            ),
            ("VehicleTypes".into(), vec![("0".into(), "CARRIER".into())]),
            ("BuildingTypes".into(), vec![("0".into(), "DEPOT".into())]),
            ("InfantryTypes".into(), vec![("0".into(), "CREW".into())]),
            (
                "CARRIER".into(),
                vec![
                    ("Strength".into(), "500".into()),
                    ("DeploysInto".into(), "DEPOT".into()),
                    ("Enslaves".into(), "CREW".into()),
                    ("SlavesNumber".into(), "2".into()),
                    ("ResourceGatherer".into(), "yes".into()),
                ],
            ),
            (
                "DEPOT".into(),
                vec![
                    ("Strength".into(), "500".into()),
                    ("UndeploysInto".into(), "CARRIER".into()),
                    ("Enslaves".into(), "CREW".into()),
                    ("SlavesNumber".into(), "2".into()),
                    ("Foundation".into(), "2x2".into()),
                ],
            ),
            (
                "CREW".into(),
                vec![
                    ("Strength".into(), "50".into()),
                    ("Speed".into(), "4".into()),
                ],
            ),
        ]));
        let factory = Unit {
            id: 4,
            side,
            kind: KIND_BASE,
            x: 1,
            y: 1,
            hp: 1000,
        };
        let mut b = Battle::new(26, 12, vec![factory], vec![false; 26 * 12]);
        b.set_campaign(true);
        assert!(b.reserve_structure(4, 5, 3));
        assert!(b.set_factory_apron(4));
        let truck = Unit {
            id: 9,
            side,
            kind: KIND_TANK,
            x: 3,
            y: 2,
            hp: 500,
        };
        if produced {
            assert!(b.spawn_factory_vehicle(truck, MOBILITY_LAND, 4, 5, 8, None));
        } else {
            assert!(b.reinforce(Unit { x: 7, ..truck }));
        }
        let meta = HashMap::from([(
            9,
            UnitMeta {
                type_id: Some("CARRIER".into()),
                ..Default::default()
            },
        )]);
        (b, rules, meta, Harvest::new(&[[18, 5, 40]]))
    }

    #[test]
    fn crew_search_starts_only_after_delivery_and_uses_vehicle_identity() {
        for side in [SIDE_PLAYER, SIDE_ENEMY] {
            let (mut b, rules, meta, mut harvest) = mobile_depot(side, true);
            let mut requested = false;
            for _ in 0..256 {
                harvest.tick(&mut b, &rules, &meta);
                let master = &harvest.slaves.masters[&9];
                if b.awaiting_factory_exit(9) {
                    assert_eq!(b.factory_delivery(4).unwrap().0, 9);
                    assert!(master.pending_hunt);
                    assert!(master.parking.is_none());
                } else if let Some(target) = master.parking {
                    assert!(!master.pending_hunt);
                    assert!(chebyshev(target.0, target.1, 18, 5) <= 3);
                    requested = true;
                    break;
                }
                b.tick();
            }
            assert!(requested);
        }
    }

    #[test]
    fn guard_wake_moves_to_the_field_instead_of_unfolding_at_the_stop() {
        let (mut b, rules, meta, _) = mobile_depot(SIDE_PLAYER, false);
        let mut harvest = Harvest::new(&[[10, 2, 40]]);
        assert!(b.can_unfold(SIDE_PLAYER, 9, 2, 2));
        harvest.tick(&mut b, &rules, &meta);
        assert!(harvest.slaves.masters[&9].parking.is_none());
        b.tick();
        harvest.tick(&mut b, &rules, &meta);
        let master = &harvest.slaves.masters[&9];
        assert!(!master.morph_ready);
        let (x, y) = master
            .parking
            .expect("guard must seek a legal parking cell");
        assert!(chebyshev(x, y, 10, 2) < 3);
    }

    #[test]
    fn only_human_factory_missions_require_explored_ore() {
        for (side, revealed, expected) in [
            (SIDE_PLAYER, false, false),
            (SIDE_PLAYER, true, true),
            (SIDE_ENEMY, false, true),
        ] {
            let (mut b, rules, mut meta, mut harvest) = mobile_depot(side, true);
            let mut sight = VisionState::new(26, 12);
            if revealed {
                sight.reveal_building(18, 5, 1, 1, 1);
            }
            assert_eq!(sight.is_explored(18, 5), revealed);
            let mut next_id = 10;
            let mut income = [0; 256];
            for _ in 0..256 {
                harvest.tick_with_slaves(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    super::super::OreIncome {
                        sides: &mut income,
                        mission: None,
                    },
                    Some(&sight),
                );
                // The door may close before the final exit stride is complete.
                if !harvest.slaves.masters[&9].pending_hunt {
                    break;
                }
                b.tick();
            }
            assert!(!b.awaiting_factory_exit(9));
            assert!(!harvest.slaves.masters[&9].pending_hunt);
            assert_eq!(
                harvest.slaves.masters[&9].parking.is_some(),
                expected,
                "{side} {revealed}"
            );
        }
    }

    #[test]
    fn factory_search_cancellation_and_map_guard_do_not_claim_distant_ore() {
        for produced in [false, true] {
            let (mut b, rules, meta, mut harvest) = mobile_depot(SIDE_PLAYER, produced);
            harvest.tick(&mut b, &rules, &meta);
            if produced {
                harvest.interrupt_ordered(&[9], b.tick_count());
            }
            for _ in 0..128 {
                b.tick();
                harvest.tick(&mut b, &rules, &meta);
                let master = &harvest.slaves.masters[&9];
                assert!(!master.pending_hunt && master.parking.is_none() && !master.morph_ready);
            }
            assert!(!b.awaiting_factory_exit(9));
        }
    }

    #[test]
    fn parking_search_does_not_straddle_the_occupied_start_cell() {
        let truck = Unit {
            id: 1,
            side: SIDE_ENEMY,
            kind: KIND_TANK,
            x: 8,
            y: 8,
            hp: 500,
        };
        let mut b = Battle::new(16, 16, vec![truck], vec![false; 256]);
        let mut ore = Vec::new();
        for x in 7..=12 {
            for y in 8..=12 {
                if x + y >= 18 {
                    ore.push([x, y, 10]);
                }
            }
        }
        let field = OreField::from_start(&ore);
        assert_eq!(
            parking_cell(&mut b, &field, &truck, (9, 9), (2, 2), 4),
            Some((9, 6))
        );
    }

    #[test]
    fn placed_area_guard_searches_on_the_first_visit_while_guard_waits() {
        for area in [true, false] {
            let (mut b, mut rules, meta, mut harvest) = mobile_depot(SIDE_ENEMY, false);
            rules.general.slave_miner.kick_frame_delay = 150;
            if area {
                b.scenario_area_guard(9);
            }
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            let master = &harvest.slaves.masters[&9];
            assert_eq!(master.parking.is_some(), area);
            assert!(!master.morph_ready);
        }
    }

    #[test]
    fn campaign_crew_drives_deploys_and_pays_the_master_house() {
        use crate::battle::factory::Factory;
        use crate::battle::harvest::OreIncome;
        use crate::mission::Mission;
        let (mut b, rules, mut meta, mut harvest) = mobile_depot(SIDE_ENEMY, false);
        let map = serde_json::from_value(serde_json::json!({
            "Houses": [["0","Mine"],["1","Other"]],
            "Mine": [["Credits","1"]],
            "Other": [["Credits","2"]]
        }))
        .unwrap();
        let mut mission = Mission::new(&map);
        mission.bind_battle_owner(&mut b, 9, "Mine");
        let mut sides = [0; 256];
        let mut next = 10;
        let mut factory = Factory::default();
        for _ in 0..900 {
            b.tick();
            crate::battle::deploy::finish_unfolds(&mut b, &rules, &mut factory, &mut meta);
            harvest.tick_with_slaves(
                &mut b,
                &rules,
                &mut meta,
                &mut next,
                OreIncome {
                    sides: &mut sides,
                    mission: Some(&mut mission),
                },
                None,
            );
            harvest.flush_crew_morphs(&mut b, &rules, &mut factory, &mut meta);
            if mission.plans[0].credits > 100 {
                break;
            }
        }
        let master = unit_by_sorted_id(b.units(), 9).unwrap();
        assert!(master.x > 7);
        assert_eq!(master.kind, KIND_BASE);
        assert_eq!(harvest.slaves.masters[&9].nodes.len(), 2);
        assert_eq!(mission.plans[1].credits, 200);
        assert!(mission.plans[0].credits > 100);
        assert_eq!(sides, [0; 256]);
    }
}
