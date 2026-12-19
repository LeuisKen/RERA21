//! Slave miner masters (YAREFN / SMIN) and crew harvest → deposit cycle.
//!
//! Deployed buildings with Enslaves + SlavesNumber>0 drive infantry nodes.
//! Undeployed SMIN vehicles hunt ore; DeployInto stays on the deploy card.
//! Spawning needs session `UnitMeta` + `next_id` via [`SlaveBridge`].
//!
//! Limbo is approximated by a shelved flag + stop (no Battle limbo API yet).
//! Master death / sale calls FreeSlaves: stop crew and detach from the yard.
//! Civilian house flip needs a neutral-capable Battle transfer — combatant
//! `power_capture` is used when a freed side is supplied.
//!
//! Hot path: unit id binary search, slave→master index, radial ore rings
//! (no per-slave full ore-table walk), type checks without Enslaves clones.

use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_PLAYER, Unit};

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
    kick_left: u32,
    pending_hunt: bool,
}

/// Mutable session handles required to spawn / register slave infantry.
pub(super) struct SlaveBridge<'a> {
    pub meta: &'a mut HashMap<u32, UnitMeta>,
    pub next_id: &'a mut u32,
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
                    let ok = matches!(
                        unit_by_sorted_id(units, node.unit_id),
                        Some(u) if u.hp > 0
                    );
                    if !ok {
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
        // Rebuild slave_of from living masters after retain (single pass, reused clear).
        self.rebuild_slave_index();
        while let Some(id) = self.scratch_ids.pop() {
            // SlaveManager FreeSlaves: detach crew before dropping the master entry.
            self.free_slaves(b, id, None);
        }
    }

    /// Sale / morph-unspawn path: release living crew from master control.
    pub(super) fn release_master(&mut self, b: &mut Battle, master_id: u32) {
        self.free_slaves(b, master_id, None);
    }

    /// FreeSlaves: last node first — stop, clear cargo, drop slaveOwner bookkeeping.
    /// Ownership flips to `freed_side` when provided and accepted by `power_capture`
    /// (player / enemy / ally). Civilian (neutral) transfer needs a Battle API —
    /// until then crew stay on-map but leave the slave yard.
    fn free_slaves(&mut self, b: &mut Battle, master_id: u32, freed_side: Option<u8>) {
        let Some(mut master) = self.masters.remove(&master_id) else {
            return;
        };
        master.regen_at.clear();
        // Baseline walks crew last→first.
        while let Some(node) = master.nodes.pop() {
            let id = node.unit_id;
            self.slave_of.remove(&id);
            let Some(su) = unit_by_sorted_id(b.units(), id).copied() else {
                continue;
            };
            if su.hp <= 0 {
                continue;
            }
            b.stop(&[id]);
            // Ownership flip when a combatant freed_side is provided. Neutral/civilian
            // house needs a Battle transfer API (power_capture rejects SIDE_NEUTRAL).
            if let Some(new_side) = freed_side {
                if su.side != new_side {
                    let _ = b.power_capture(id, new_side);
                }
            }
        }
    }

    /// Register living Enslaves masters.
    pub(super) fn sync(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        for unit in b.units() {
            if unit.hp <= 0 {
                continue;
            }
            let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            if !is_slave_master_type(rules, type_id) {
                continue;
            }
            match self.masters.entry(unit.id) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let Some(spec) = slave_master_spec(rules, type_id) else {
                        continue;
                    };
                    slot.insert(Master {
                        side: unit.side,
                        slave_type: spec.slave_type,
                        slaves_number: spec.slaves_number,
                        regen_rate: spec.regen_rate,
                        reload_rate: spec.reload_rate,
                        nodes: Vec::new(),
                        regen_at: Vec::new(),
                        initialized: false,
                        kick_left: 0,
                        pending_hunt: unit.kind == KIND_TANK,
                    });
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().side = unit.side;
                }
            }
        }
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.masters.keys().copied());
        let units = b.units();
        for i in 0..self.scratch_ids.len() {
            let id = self.scratch_ids[i];
            let still = match unit_by_sorted_id(units, id) {
                Some(u) if u.hp > 0 => meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|tid| is_slave_master_type(rules, tid)),
                _ => false,
            };
            if !still {
                if let Some(master) = self.masters.remove(&id) {
                    for node in master.nodes {
                        self.slave_of.remove(&node.unit_id);
                    }
                }
            }
        }
    }

    pub(super) fn is_master(&self, id: u32) -> bool {
        self.masters.contains_key(&id)
    }

    pub(super) fn is_slave_unit(&self, id: u32) -> bool {
        self.slave_of.contains_key(&id)
    }

    /// Interrupt slave crew (and vehicle hunt) for player orders.
    /// Does not issue Battle::stop — caller already cancelled unit orders.
    pub(super) fn interrupt(&mut self, ids: &[u32]) {
        for &id in ids {
            if let Some(master) = self.masters.get_mut(&id) {
                master.pending_hunt = false;
                master.kick_left = 0;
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

    /// One economy pass over every master (stable id order). No new spawns.
    pub(super) fn tick(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        field: &mut OreField,
        income: &mut [u32; 256],
        bridge: Option<&mut SlaveBridge<'_>>,
    ) {
        let tick = b.tick_count();
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.masters.keys().copied());
        for i in 0..self.scratch_ids.len() {
            let master_id = self.scratch_ids[i];
            self.tick_master(b, rules, meta, field, income, bridge.is_some(), master_id, tick);
        }
        let _ = bridge;
    }

    /// Economy pass that may spawn / regenerate crew via session id allocator.
    pub(super) fn tick_spawn(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        field: &mut OreField,
        income: &mut [u32; 256],
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let tick = b.tick_count();
        self.scratch_ids.clear();
        self.scratch_ids.extend(self.masters.keys().copied());
        for i in 0..self.scratch_ids.len() {
            let master_id = self.scratch_ids[i];
            {
                let mut bridge = SlaveBridge { meta, next_id };
                self.ensure_crew(b, rules, &mut bridge, master_id, tick);
            }
            self.tick_master(b, rules, meta, field, income, true, master_id, tick);
        }
    }

    fn rebuild_slave_index(&mut self) {
        self.slave_of.clear();
        for (&master_id, master) in &self.masters {
            for node in &master.nodes {
                self.slave_of.insert(node.unit_id, master_id);
            }
        }
    }

    fn tick_master(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        field: &mut OreField,
        income: &mut [u32; 256],
        _spawn_ready: bool,
        master_id: u32,
        _tick: u32,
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
            self.tick_vehicle(b, rules, field, master_id, &unit);
            return;
        }

        if unit.kind == KIND_BASE && b.buildup(master_id).is_some() {
            return;
        }

        // Relocate probe → pending_hunt for deploy card.
        {
            let short = i32::from(rules.general.slave_miner.short_scan);
            let long = i32::from(rules.general.slave_miner.long_scan);
            let correction = i32::from(rules.general.slave_miner.scan_correction);
            let has_short = find_ore_in_radius(field, unit.x, unit.y, short).is_some();
            if !has_short {
                if let Some((ox, oy)) = find_ore_in_radius(field, unit.x, unit.y, long) {
                    let to_own = chebyshev(unit.x, unit.y, ox, oy);
                    if correction < to_own {
                        if let Some(master) = self.masters.get_mut(&master_id) {
                            master.pending_hunt = true;
                        }
                    }
                }
            }
        }

        let scan = i32::from(rules.general.slave_miner.slave_scan);
        let node_count = self
            .masters
            .get(&master_id)
            .map(|m| m.nodes.len())
            .unwrap_or(0);
        for ni in 0..node_count {
            self.tick_node(b, rules, field, income, master_id, ni, &unit, scan);
        }
    }

    fn ensure_crew(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        bridge: &mut SlaveBridge<'_>,
        master_id: u32,
        tick: u32,
    ) {
        let Some(mu) = unit_by_sorted_id(b.units(), master_id).copied() else {
            return;
        };
        // Initial fill — one spawn per borrow so slave_of can update.
        let need_init = self
            .masters
            .get(&master_id)
            .is_some_and(|m| !m.initialized);
        if need_init {
            if let Some(master) = self.masters.get_mut(&master_id) {
                master.initialized = true;
            }
            loop {
                let spawned = {
                    let Some(master) = self.masters.get_mut(&master_id) else {
                        break;
                    };
                    if (master.nodes.len() as u8) >= master.slaves_number {
                        break;
                    }
                    spawn_slave(b, rules, bridge, master, &mu)
                };
                let Some(id) = spawned else {
                    break;
                };
                self.slave_of.insert(id, master_id);
            }
        }
        // Regen due — count expired stamps, then spawn without a due Vec.
        let due_count = {
            let Some(master) = self.masters.get_mut(&master_id) else {
                return;
            };
            let before = master.regen_at.len();
            master.regen_at.retain(|&at| tick < at);
            before.saturating_sub(master.regen_at.len())
        };
        for _ in 0..due_count {
            let spawned = {
                let Some(master) = self.masters.get_mut(&master_id) else {
                    break;
                };
                if (master.nodes.len() as u8) >= master.slaves_number {
                    break;
                }
                spawn_slave(b, rules, bridge, master, &mu)
            };
            let Some(id) = spawned else {
                break;
            };
            self.slave_of.insert(id, master_id);
        }
    }

    fn tick_vehicle(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        field: &mut OreField,
        master_id: u32,
        unit: &Unit,
    ) {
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
            if chebyshev(su.x, su.y, mx, my) <= 1 {
                node.cargo = 0;
                node.ore_loads = 0;
                node.gem_loads = 0;
                node.shelved = true;
                node.phase = SlavePhase::Reloading;
                node.reload_left = master.reload_rate.max(1);
                b.stop(&[node.unit_id]);
                continue;
            }
            node.phase = SlavePhase::Returning;
            issue_move(b, unit.side, node.unit_id, mx, my);
        }

        let kick_delay = u32::from(rules.general.slave_miner.kick_frame_delay);
        if !master.pending_hunt {
            if master.kick_left < kick_delay {
                master.kick_left = master.kick_left.saturating_add(1);
            }
            return;
        }
        let long = i32::from(rules.general.slave_miner.long_scan);
        if let Some((ox, oy)) = find_ore_in_radius(field, unit.x, unit.y, long) {
            if (unit.x, unit.y) != (ox, oy) {
                issue_move(b, unit.side, master_id, ox, oy);
            }
            master.pending_hunt = false;
            master.kick_left = 0;
        }
    }

    fn tick_node(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        field: &mut OreField,
        income: &mut [u32; 256],
        master_id: u32,
        ni: usize,
        master_unit: &Unit,
        scan: i32,
    ) {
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
            if let Some((sx, sy)) = spawn {
                node.shelved = false;
                node.phase = SlavePhase::Idle;
                issue_move(b, snap.side, snap.slave_id, sx, sy);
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
                if let Some(master) = self.masters.get_mut(&master_id) {
                    if let Some(node) = master.nodes.get_mut(ni) {
                        node.phase = SlavePhase::Idle;
                    }
                }
            }
            SlavePhase::Returning => {
                if is_at_deposit(master_unit, su.x, su.y) {
                    let gained =
                        settle_slave_cargo(rules, snap.ore_l, snap.gem_l, snap.cargo);
                    credit_side(b, income, snap.side, gained);
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.cargo = 0;
                            node.ore_loads = 0;
                            node.gem_loads = 0;
                            node.shelved = true;
                            node.phase = SlavePhase::Reloading;
                            node.reload_left = snap.reload_rate.max(1);
                        }
                    }
                    b.stop(&[snap.slave_id]);
                } else {
                    let (dx, dy) = deposit_cell(master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                }
            }
            SlavePhase::Idle | SlavePhase::MovingToOre => {
                if snap.cargo >= snap.cap && snap.cap > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.phase = SlavePhase::Returning;
                        }
                    }
                    let (dx, dy) = deposit_cell(master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                    return;
                }
                let Some((ox, oy)) = find_ore_in_radius(field, master_unit.x, master_unit.y, scan)
                else {
                    return;
                };
                if su.x == ox && su.y == oy {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.phase = SlavePhase::Harvesting;
                            node.dig_left = snap.rate.max(1);
                        }
                    }
                } else {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.phase = SlavePhase::MovingToOre;
                        }
                    }
                    issue_move(b, snap.side, snap.slave_id, ox, oy);
                }
            }
            SlavePhase::Harvesting => {
                if snap.cargo >= snap.cap && snap.cap > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.phase = SlavePhase::Returning;
                            node.dig_left = 0;
                        }
                    }
                    let (dx, dy) = deposit_cell(master_unit);
                    issue_move(b, snap.side, snap.slave_id, dx, dy);
                    return;
                }
                if snap.dig > 0 {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.dig_left = snap.dig - 1;
                        }
                    }
                    return;
                }
                let pos = (su.x, su.y);
                let stock = field.stock(pos);
                if stock <= 0 {
                    if let Some(master) = self.masters.get_mut(&master_id) {
                        if let Some(node) = master.nodes.get_mut(ni) {
                            node.phase = SlavePhase::Idle;
                        }
                    }
                    return;
                }
                let kind = field.kind_at(pos);
                let price = field.cell_price(rules.ore_value, rules.gem_value, pos);
                let took = if field.map_prices.contains_key(&pos) {
                    match field.take_map_action(pos) {
                        Some((true, _)) => price,
                        _ => 0,
                    }
                } else {
                    field.take_stock(pos, price.max(1) as i32) as u32
                };
                if let Some(master) = self.masters.get_mut(&master_id) {
                    if let Some(node) = master.nodes.get_mut(ni) {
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

fn slave_master_spec(rules: &Rules, type_id: &str) -> Option<MasterSpec> {
    let techno = rules.get(type_id)?;
    let ability = rules.abilities(techno.index)?;
    if ability.enslaves.is_empty() || ability.slaves_number == 0 {
        return None;
    }
    Some(MasterSpec {
        slave_type: ability.enslaves.clone(),
        slaves_number: ability.slaves_number,
        regen_rate: u32::from(ability.slave_regen_rate),
        reload_rate: if ability.reload_ticks > 0 {
            ability.reload_ticks.min(900)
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

fn spawn_slave(
    b: &mut Battle,
    rules: &Rules,
    bridge: &mut SlaveBridge<'_>,
    master: &mut Master,
    master_unit: &Unit,
) -> Option<u32> {
    let techno = rules.get(&master.slave_type)?;
    if !advance_next_id(b, bridge.meta, bridge.next_id) {
        return None;
    }
    let id = *bridge.next_id;
    let hp = techno.strength.max(1);
    let (sx, sy) = find_spawn_cell(b, master_unit.x, master_unit.y, 2, 2)
        .unwrap_or((master_unit.x, master_unit.y));
    let unit = Unit {
        id,
        side: master.side,
        x: sx,
        y: sy,
        hp,
        kind: KIND_INFANTRY,
    };
    if !b.reinforce_as(unit, techno.mobility) {
        return None;
    }
    bridge.meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(b, id, techno);
    b.set_worker(id, true);
    *bridge.next_id = bridge.next_id.saturating_add(1);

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
        shelved: false,
    });
    Some(id)
}

fn find_spawn_cell(b: &Battle, ax: i32, ay: i32, fw: i32, fh: i32) -> Option<(i32, i32)> {
    for radius in 1i32..=3 {
        for oy in -radius..=radius {
            for ox in -radius..=radius {
                if ox.abs() != radius && oy.abs() != radius {
                    continue;
                }
                let tx = ax.saturating_add(ox);
                let ty = ay.saturating_add(oy);
                if tx >= ax
                    && ty >= ay
                    && tx < ax.saturating_add(fw)
                    && ty < ay.saturating_add(fh)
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

/// Nearest stocked ore within Chebyshev radius; stable by `(dist, x, y)`.
/// Ring walk with early exit — matches baseline radial finder, no full ore table.
fn find_ore_in_radius(field: &OreField, ox: i32, oy: i32, radius: i32) -> Option<(i32, i32)> {
    if radius < 0 {
        return None;
    }
    if field.stock((ox, oy)) > 0 {
        return Some((ox, oy));
    }
    for r in 1..=radius {
        let mut best: Option<(i32, i32)> = None;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dy.abs() != r {
                    continue;
                }
                let x = ox.saturating_add(dx);
                let y = oy.saturating_add(dy);
                if field.stock((x, y)) <= 0 {
                    continue;
                }
                match best {
                    None => best = Some((x, y)),
                    Some(cur) if (x, y) < cur => best = Some((x, y)),
                    _ => {}
                }
            }
        }
        if let Some(cell) = best {
            return Some(cell);
        }
    }
    None
}

fn deposit_cell(master: &Unit) -> (i32, i32) {
    if master.kind == KIND_BASE {
        (
            master.x.saturating_add(1),
            master.y.saturating_add(1),
        )
    } else {
        (master.x, master.y)
    }
}

fn is_at_deposit(master: &Unit, x: i32, y: i32) -> bool {
    let (dx, dy) = deposit_cell(master);
    if x == dx && y == dy {
        return true;
    }
    if master.kind == KIND_BASE {
        if x == dx && y == dy.saturating_sub(1) {
            return true;
        }
        return (x - dx).abs() + (y - dy).abs() <= 1;
    }
    chebyshev(x, y, master.x, master.y) <= 1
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

fn credit_side(b: &mut Battle, income: &mut [u32; 256], side: u8, amount: u32) {
    if amount == 0 {
        return;
    }
    if side == SIDE_PLAYER {
        b.grant(amount);
    } else {
        let slot = usize::from(side);
        if slot < income.len() {
            income[slot] = income[slot].saturating_add(amount);
        }
    }
}

fn issue_move(b: &mut Battle, side: u8, id: u32, x: i32, y: i32) {
    if side == SIDE_PLAYER {
        b.move_to(&[id], x, y);
    } else {
        b.ai_move_for(side, &[id], x, y);
    }
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}
