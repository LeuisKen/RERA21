//! Unit order queues: issue, queue, interrupt, cancel, and execute.
//! Covers every baseline `OrderType`, including force move/attack, attack-move,
//! area guard, designated gather, engineer capture/repair, dock rearm, and
//! runtime alliance intents.
//!
//! # Integrator wiring (outside this card's write set)
//! In `crates/sim/src/battle.rs`:
//! - `mod orders;`
//! - `pub use orders::{AllianceIntent, OrderBank, OrderEffect, resolve_order_kind};`
//! - field `order_bank: orders::OrderBank`
//! - `order_bank: orders::OrderBank::default()` inside `Battle::new`
//! - after ordinary order resolution each tick: `self.tick_order_queues();`
//! - from stop / ownership-change cancel sites: `self.cancel_unit_orders(ids);`
//!
//! Match session should call [`Battle::issue_player_orders`] (or the typed
//! helpers) from the JSON / action surface instead of re-implementing queues.

use alloc::vec::Vec;

use crate::orders::admission::{OrderCaps, OrderOccupancy};
use crate::orders::{
    MAX_QUEUED_PER_UNIT, ORDER_UNIT_LIMIT, OrderFocus, OrderKind, OrderSpec, QUEUE_GAP_TICKS,
};

use super::{Battle, KIND_BASE, Order, SIDE_NEUTRAL, SIDE_PLAYER, Unit, maneuvers::Maneuver};

/// Contiguous pending slots per unit (head = active / next).
const QUEUE_SLOTS: usize = MAX_QUEUED_PER_UNIT as usize;
/// Runtime alliance overlay pairs (from, to) with formed flag packed in bit0 of meta.
const ALLY_CAP: usize = 64;
/// Cheer cooldown ticks (baseline `maximumCheerRate` default when rules absent).
const CHEER_COOLDOWN: u32 = 15 * 15;

/// One queued / in-flight order for a unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Pending {
    kind: OrderKind,
    focus: OrderFocus,
    /// Absolute tick when this pending may start (queued gap).
    ready_at: u32,
    sequence: u32,
}

/// Per-unit contiguous order ring.
#[derive(Clone, Copy, Debug)]
struct UnitOrders {
    unit: u32,
    len: u8,
    slots: [Pending; QUEUE_SLOTS],
}

impl UnitOrders {
    fn empty(unit: u32) -> Self {
        Self {
            unit,
            len: 0,
            slots: [Pending {
                kind: OrderKind::Stop,
                focus: OrderFocus::None,
                ready_at: 0,
                sequence: 0,
            }; QUEUE_SLOTS],
        }
    }

    fn depth(&self) -> u32 {
        u32::from(self.len)
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, pending: Pending) -> bool {
        if self.len as usize >= QUEUE_SLOTS {
            return false;
        }
        self.slots[self.len as usize] = pending;
        self.len = self.len.saturating_add(1);
        true
    }

    fn pop_front(&mut self) -> Option<Pending> {
        if self.len == 0 {
            return None;
        }
        let head = self.slots[0];
        let n = self.len as usize;
        for i in 1..n {
            self.slots[i - 1] = self.slots[i];
        }
        self.len = self.len.saturating_sub(1);
        Some(head)
    }

    fn front(&self) -> Option<&Pending> {
        if self.len == 0 {
            None
        } else {
            Some(&self.slots[0])
        }
    }
}

/// Runtime alliance intent drained by match / diplomacy wiring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AllianceIntent {
    pub from: u8,
    pub to: u8,
    /// true = form / accept; false = break / cancel.
    pub form: bool,
}

/// Gather / dock / rearm / factory side effects for the match layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderEffect {
    /// Designated ore cell; match should bind miner gather target.
    GatherAt { unit: u32, x: i32, y: i32 },
    /// Stop / interrupt harvest for this unit.
    HarvestStop { unit: u32 },
    /// Dock / return-ore / wing rearm at a friendly pad or refinery.
    RearmDock { unit: u32, dock: u32 },
    /// Enter-transport request; match supplies real passenger sizes.
    /// Only emitted when neither side is Air-zone (baseline EnterTransport).
    Board { unit: u32, carrier: u32 },
    /// Deploy / deploy-selected; match owns morph / brace / soft unload.
    Deploy { unit: u32 },
    /// Cheer accepted for infantry (presentation).
    Cheer { unit: u32 },
    /// Move on a factory building: set producer rally cell (baseline MoveOrder).
    RallyAt { building: u32, x: i32, y: i32 },
    /// Stop on a factory / repair pad: reset rally to the default exit cell.
    RallyReset { building: u32 },
    /// Deploy on a non-primary factory building: crown it primary for its class.
    SetPrimary { building: u32 },
}

/// Contiguous order bank owned by [`Battle`].
#[derive(Clone, Debug, Default)]
pub struct OrderBank {
    units: Vec<UnitOrders>,
    scratch: Vec<u32>,
    /// Reused (unit, pending) pairs for [`Battle::tick_order_queues`].
    ready: Vec<(u32, Pending)>,
    effects: Vec<OrderEffect>,
    alliance: Vec<AllianceIntent>,
    /// Packed pairs `(lo, hi)` of allied sides from runtime toggles.
    ally_pairs: Vec<(u8, u8)>,
    caps: OrderCaps,
    next_sequence: u32,
    cheer_ready_at: u32,
    pending_total: u32,
}

impl OrderBank {
    pub fn caps(&self) -> OrderCaps {
        self.caps
    }

    pub fn set_caps(&mut self, caps: OrderCaps) {
        self.caps = caps;
    }

    pub fn pending_total(&self) -> u32 {
        self.pending_total
    }

    pub fn drain_effects(&mut self) -> &[OrderEffect] {
        // Caller observes then clears via clear_effects.
        self.effects.as_slice()
    }

    pub fn clear_effects(&mut self) {
        self.effects.clear();
    }

    pub fn drain_alliance(&mut self) -> &[AllianceIntent] {
        self.alliance.as_slice()
    }

    pub fn clear_alliance(&mut self) {
        self.alliance.clear();
    }

    fn find_mut(&mut self, unit: u32) -> Option<&mut UnitOrders> {
        self.units
            .binary_search_by_key(&unit, |u| u.unit)
            .ok()
            .map(|i| &mut self.units[i])
    }

    fn find(&self, unit: u32) -> Option<&UnitOrders> {
        self.units
            .binary_search_by_key(&unit, |u| u.unit)
            .ok()
            .map(|i| &self.units[i])
    }

    fn find_index(&self, unit: u32) -> Option<usize> {
        self.units.binary_search_by_key(&unit, |u| u.unit).ok()
    }

    /// Keep `units` sorted by id so mass issue / dequeue stay O(log n) per row.
    fn ensure(&mut self, unit: u32) -> &mut UnitOrders {
        match self.units.binary_search_by_key(&unit, |u| u.unit) {
            Ok(i) => &mut self.units[i],
            Err(i) => {
                self.units.insert(i, UnitOrders::empty(unit));
                &mut self.units[i]
            }
        }
    }

    fn recompute_pending(&mut self) {
        let mut total = 0u32;
        for u in &self.units {
            total = total.saturating_add(u.depth());
        }
        self.pending_total = total;
    }

    fn occupancy(&self, unit: u32) -> OrderOccupancy {
        OrderOccupancy {
            pending_total: self.pending_total,
            unit_depth: self.find(unit).map(UnitOrders::depth).unwrap_or(0),
        }
    }

    fn ally_index(a: u8, b: u8) -> (u8, u8) {
        if a <= b { (a, b) } else { (b, a) }
    }

    fn has_ally_pair(&self, a: u8, b: u8) -> bool {
        let key = Self::ally_index(a, b);
        self.ally_pairs.iter().any(|&p| p == key)
    }

    fn set_ally_pair(&mut self, a: u8, b: u8, form: bool) {
        let key = Self::ally_index(a, b);
        if form {
            if !self.has_ally_pair(a, b) && self.ally_pairs.len() < ALLY_CAP {
                self.ally_pairs.push(key);
            }
        } else {
            self.ally_pairs.retain(|&p| p != key);
        }
    }
}

impl Battle {
    /// Issue one order kind to many units. Returns how many units accepted work.
    ///
    /// Non-queued: clears that unit's pending ring and executes immediately
    /// (interrupt). Queued: appends behind current work when capacity allows.
    ///
    /// Group Move / ForceMove / AttackMove / Scatter / Attack / ForceAttack /
    /// GuardArea / Gather run as one batch so formation / group-center length is
    /// computed once — never per-unit full-team rescans.
    pub fn issue_player_orders(&mut self, ids: &[u32], spec: OrderSpec) -> u32 {
        if self.winner.is_some() || ids.is_empty() {
            return 0;
        }
        let limit = self.order_bank.caps.admit_batch(ids.len() as u32);
        if limit == 0 {
            return 0;
        }
        self.order_bank.scratch.clear();
        for &id in ids.iter().take(limit as usize) {
            if self.living_player(id) {
                self.order_bank.scratch.push(id);
            }
        }
        self.order_bank.scratch.sort_unstable();
        self.order_bank.scratch.dedup();
        // Hard action cap.
        if self.order_bank.scratch.len() > ORDER_UNIT_LIMIT as usize {
            self.order_bank.scratch.truncate(ORDER_UNIT_LIMIT as usize);
        }
        let selected = core::mem::take(&mut self.order_bank.scratch);
        let accepted = if !spec.queued && Self::batches_as_group(spec.kind) {
            self.execute_group_orders(&selected, spec)
        } else {
            let mut n = 0u32;
            for &id in &selected {
                if self.accept_one_order(id, spec) {
                    n = n.saturating_add(1);
                }
            }
            n
        };
        self.order_bank.scratch = selected;
        self.order_bank.scratch.clear();
        accepted
    }

    /// Kinds that must see the full admitted group in one formation / center pass.
    fn batches_as_group(kind: OrderKind) -> bool {
        matches!(
            kind,
            OrderKind::Move
                | OrderKind::ForceMove
                | OrderKind::AttackMove
                | OrderKind::Scatter
                | OrderKind::Attack
                | OrderKind::ForceAttack
                | OrderKind::GuardArea
                | OrderKind::Gather
        )
    }

    /// One-shot group execute: clear queues, then call the multi-id helpers once.
    fn execute_group_orders(&mut self, ids: &[u32], spec: OrderSpec) -> u32 {
        if ids.is_empty() {
            return 0;
        }
        if !spec.kind.target_optional() && spec.focus.is_none() {
            return 0;
        }
        for &id in ids {
            if let Some(q) = self.order_bank.find_mut(id) {
                q.clear();
            }
        }
        self.order_bank.recompute_pending();
        match spec.kind {
            OrderKind::Move => {
                let Some((x, y)) = spec.focus.cell() else {
                    return 0;
                };
                if x == i32::MIN || y == i32::MIN || x == i32::MAX || y == i32::MAX {
                    return 0;
                }
                if !self.in_bounds(x, y) {
                    return 0;
                }
                // Buildings: rally markers; mobiles: one shared formation assign.
                for &id in ids {
                    if let Some(i) = self.index_of(id) {
                        if self.units[i].kind == KIND_BASE && self.units[i].hp > 0 {
                            self.order_bank.effects.push(OrderEffect::RallyAt {
                                building: id,
                                x,
                                y,
                            });
                        }
                    }
                }
                self.move_to(ids, x, y);
                self.count_group_moved(ids)
            }
            OrderKind::ForceMove => {
                let Some((x, y)) = spec.focus.cell() else {
                    return 0;
                };
                if x == i32::MIN || y == i32::MIN || x == i32::MAX || y == i32::MAX {
                    return 0;
                }
                if !self.in_bounds(x, y) {
                    return 0;
                }
                for &id in ids {
                    self.force_move_one(id, x, y);
                }
                self.count_group_moved(ids)
            }
            OrderKind::AttackMove => {
                let mut n = 0u32;
                for &id in ids {
                    if self.exec_attack_move(id, spec.focus) {
                        n = n.saturating_add(1);
                    }
                }
                n
            }
            OrderKind::Scatter => {
                // One group-center pass for the whole selection (not per-unit length).
                self.scatter(ids);
                self.count_group_moved(ids)
            }
            OrderKind::Attack => {
                let Some(target) = spec.focus.unit() else {
                    return 0;
                };
                self.attack(ids, target);
                self.count_group_attacked(ids)
            }
            OrderKind::ForceAttack => {
                let mut n = 0u32;
                for &id in ids {
                    if self.exec_attack(id, spec.focus, true) {
                        n = n.saturating_add(1);
                    }
                }
                n
            }
            OrderKind::GuardArea => {
                let mut n = 0u32;
                for &id in ids {
                    if self.exec_guard_area(id, spec.focus) {
                        n = n.saturating_add(1);
                    }
                }
                n
            }
            OrderKind::Gather => {
                let mut n = 0u32;
                for &id in ids {
                    if self.exec_gather(id, spec.focus) {
                        n = n.saturating_add(1);
                    }
                }
                n
            }
            _ => 0,
        }
    }

    fn count_group_moved(&mut self, ids: &[u32]) -> u32 {
        let mut n = 0u32;
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 {
                continue;
            }
            if u.kind == KIND_BASE {
                n = n.saturating_add(1);
                continue;
            }
            if matches!(self.agents[i].order, Order::Move { .. }) {
                n = n.saturating_add(1);
                self.order_bank
                    .effects
                    .push(OrderEffect::HarvestStop { unit: id });
            }
        }
        n
    }

    fn count_group_attacked(&self, ids: &[u32]) -> u32 {
        let mut n = 0u32;
        for &id in ids {
            if self.index_of(id).is_some_and(|i| {
                matches!(
                    self.agents[i].order,
                    Order::Attack { .. } | Order::Move { .. } | Order::Guard { .. }
                )
            }) {
                n = n.saturating_add(1);
            }
        }
        n
    }

    /// Typed helpers — same path as [`Self::issue_player_orders`].
    pub fn order_move(&mut self, ids: &[u32], x: i32, y: i32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Move,
                focus: OrderFocus::Cell { x, y },
                queued,
            },
        )
    }

    pub fn order_force_move(&mut self, ids: &[u32], x: i32, y: i32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::ForceMove,
                focus: OrderFocus::Cell { x, y },
                queued,
            },
        )
    }

    pub fn order_attack(&mut self, ids: &[u32], target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Attack,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_force_attack(&mut self, ids: &[u32], target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::ForceAttack,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_attack_move(&mut self, ids: &[u32], x: i32, y: i32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::AttackMove,
                focus: OrderFocus::Cell { x, y },
                queued,
            },
        )
    }

    pub fn order_guard(&mut self, ids: &[u32], queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Guard,
                focus: OrderFocus::None,
                queued,
            },
        )
    }

    pub fn order_guard_area(&mut self, ids: &[u32], x: i32, y: i32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::GuardArea,
                focus: OrderFocus::Cell { x, y },
                queued,
            },
        )
    }

    pub fn order_stop(&mut self, ids: &[u32]) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Stop,
                focus: OrderFocus::None,
                queued: false,
            },
        )
    }

    pub fn order_scatter(&mut self, ids: &[u32], queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Scatter,
                focus: OrderFocus::None,
                queued,
            },
        )
    }

    pub fn order_gather(&mut self, ids: &[u32], x: i32, y: i32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Gather,
                focus: OrderFocus::Cell { x, y },
                queued,
            },
        )
    }

    pub fn order_capture(&mut self, id: u32, target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            &[id],
            OrderSpec {
                kind: OrderKind::Capture,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_repair_engineer(&mut self, id: u32, target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            &[id],
            OrderSpec {
                kind: OrderKind::Repair,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_occupy(&mut self, ids: &[u32], target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Occupy,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_enter_transport(&mut self, ids: &[u32], target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::EnterTransport,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_dock_rearm(&mut self, ids: &[u32], dock: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::Dock,
                focus: OrderFocus::Unit { id: dock },
                queued,
            },
        )
    }

    /// Cheer idle living infantry. Campaign (any house) skips the player-only
    /// admit path; player UI selections still share one cooldown latch.
    pub fn order_cheer(&mut self, ids: &[u32]) -> u32 {
        if self.winner.is_some() || ids.is_empty() {
            return 0;
        }
        let mut all_player = true;
        let mut any = false;
        for &id in ids.iter().take(ORDER_UNIT_LIMIT as usize) {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind != super::KIND_INFANTRY {
                continue;
            }
            any = true;
            if u.side != SIDE_PLAYER {
                all_player = false;
            }
        }
        if !any {
            return 0;
        }
        // Player UI cheer: one shared cooldown (baseline cheerCooldownTicks).
        // Campaign trigger 113 does not gate on cooldown.
        if all_player && self.tick < self.order_bank.cheer_ready_at {
            return 0;
        }
        let mut accepted = 0u32;
        for &id in ids.iter().take(ORDER_UNIT_LIMIT as usize) {
            if self.cheer_one(id) {
                accepted = accepted.saturating_add(1);
            }
        }
        if accepted > 0 && all_player {
            self.order_bank.cheer_ready_at = self.tick.saturating_add(CHEER_COOLDOWN);
        }
        accepted
    }

    /// Idle-only infantry cheer pulse (no cooldown mutate).
    fn cheer_one(&mut self, id: u32) -> bool {
        if !self.unit_order_idle(id) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].kind != super::KIND_INFANTRY || self.units[i].hp <= 0 {
            return false;
        }
        self.order_bank.effects.push(OrderEffect::Cheer { unit: id });
        true
    }

    pub fn order_deploy(&mut self, id: u32) -> u32 {
        self.issue_player_orders(
            &[id],
            OrderSpec {
                kind: OrderKind::Deploy,
                focus: OrderFocus::None,
                queued: false,
            },
        )
    }

    pub fn order_deploy_selected(&mut self, ids: &[u32]) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::DeploySelected,
                focus: OrderFocus::None,
                queued: false,
            },
        )
    }

    /// Factory rally point (Move on a building).
    pub fn order_rally(&mut self, building: u32, x: i32, y: i32) -> u32 {
        self.order_move(&[building], x, y, false)
    }

    /// Crown primary factory (Deploy on a building).
    pub fn order_set_primary(&mut self, building: u32) -> u32 {
        self.order_deploy(building)
    }

    /// Alias for dock / hangar reload.
    pub fn order_reload(&mut self, ids: &[u32], dock: u32, queued: bool) -> u32 {
        self.order_dock_rearm(ids, dock, queued)
    }

    /// Alias for enter-transport / load.
    pub fn order_load(&mut self, ids: &[u32], carrier: u32, queued: bool) -> u32 {
        self.order_enter_transport(ids, carrier, queued)
    }

    pub fn order_place_bomb(&mut self, ids: &[u32], target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            ids,
            OrderSpec {
                kind: OrderKind::PlaceBomb,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    pub fn order_repeat_capture(&mut self, id: u32, target: u32, queued: bool) -> u32 {
        self.issue_player_orders(
            &[id],
            OrderSpec {
                kind: OrderKind::RepeatCapture,
                focus: OrderFocus::Unit { id: target },
                queued,
            },
        )
    }

    /// Queue a diplomacy toggle. Overlay updates immediately for order queries;
    /// intents are drained for the diplomacy / match parent to persist seats.
    pub fn toggle_alliance(&mut self, from: u8, to: u8, form: bool) -> bool {
        if from == to || from == SIDE_NEUTRAL || to == SIDE_NEUTRAL {
            return false;
        }
        if !self.is_combatant(from) || !self.is_combatant(to) {
            return false;
        }
        if self.skirmish_eliminated(from) || self.skirmish_eliminated(to) {
            return false;
        }
        if self.order_bank.alliance.len() >= ALLY_CAP {
            return false;
        }
        self.order_bank.set_ally_pair(from, to, form);
        self.order_bank.alliance.push(AllianceIntent { from, to, form });
        true
    }

    /// Hostile check that honours runtime alliance overlay from this bank.
    pub fn orders_hostile(&self, a: u8, b: u8) -> bool {
        if a == b {
            return false;
        }
        if self.order_bank.has_ally_pair(a, b) {
            return false;
        }
        self.hostile(a, b)
    }

    /// Allied check that honours runtime alliance overlay.
    pub fn orders_allied(&self, a: u8, b: u8) -> bool {
        if a == b {
            return true;
        }
        if self.order_bank.has_ally_pair(a, b) {
            return true;
        }
        self.allied(a, b)
    }

    /// Drop pending rings for the listed units (ownership change / stop).
    pub fn cancel_unit_orders(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        self.order_bank.scratch.clear();
        for &id in ids {
            self.order_bank.scratch.push(id);
        }
        self.order_bank.scratch.sort_unstable();
        self.order_bank.scratch.dedup();
        let selected = core::mem::take(&mut self.order_bank.scratch);
        for &id in &selected {
            if let Some(i) = self.order_bank.find_index(id) {
                self.order_bank.units[i].clear();
            }
        }
        self.order_bank.scratch = selected;
        self.order_bank.scratch.clear();
        self.order_bank.units.retain(|u| u.len > 0);
        self.order_bank.recompute_pending();
    }

    /// Advance queued orders when a unit is idle and the gap clock has elapsed.
    pub fn tick_order_queues(&mut self) {
        if self.winner.is_some() || self.order_bank.units.is_empty() {
            return;
        }
        let tick = self.tick;
        // Pass 1: record ready queue *indices* (no secondary id→row scan later).
        self.order_bank.scratch.clear();
        let qn = self.order_bank.units.len();
        for i in 0..qn {
            let q = &self.order_bank.units[i];
            if q.len == 0 {
                continue;
            }
            let Some(front) = q.front() else {
                continue;
            };
            if front.ready_at > tick {
                continue;
            }
            if !self.unit_order_idle(q.unit) {
                continue;
            }
            self.order_bank.scratch.push(i as u32);
        }
        // Pass 2: pop by index into reusable ready buffer, then execute.
        self.order_bank.ready.clear();
        let indices = core::mem::take(&mut self.order_bank.scratch);
        for &qi in &indices {
            let i = qi as usize;
            if i >= self.order_bank.units.len() {
                continue;
            }
            let unit = self.order_bank.units[i].unit;
            if let Some(pending) = self.order_bank.units[i].pop_front() {
                self.order_bank.ready.push((unit, pending));
            }
        }
        self.order_bank.scratch = indices;
        self.order_bank.scratch.clear();
        let ready = core::mem::take(&mut self.order_bank.ready);
        for &(unit, pending) in &ready {
            let spec = OrderSpec {
                kind: pending.kind,
                focus: pending.focus,
                queued: false,
            };
            let _ = self.execute_order(unit, spec);
        }
        self.order_bank.ready = ready;
        self.order_bank.ready.clear();
        self.order_bank.units.retain(|u| u.len > 0);
        self.order_bank.recompute_pending();
    }

    /// Read-only pending depth for UI / tests.
    pub fn unit_order_depth(&self, id: u32) -> u32 {
        self.order_bank.find(id).map(UnitOrders::depth).unwrap_or(0)
    }

    /// Side-effect buffer since last clear (gather / rearm / cheer / harvest /
    /// factory rally / primary).
    pub fn order_effects(&self) -> &[OrderEffect] {
        self.order_bank.effects.as_slice()
    }

    pub fn clear_order_effects(&mut self) {
        self.order_bank.clear_effects();
    }

    pub fn alliance_intents(&self) -> &[AllianceIntent] {
        self.order_bank.alliance.as_slice()
    }

    pub fn clear_alliance_intents(&mut self) {
        self.order_bank.clear_alliance();
    }

    fn accept_one_order(&mut self, id: u32, spec: OrderSpec) -> bool {
        if !self.living_player(id) {
            return false;
        }
        // Baseline UnitOrderTrait.addOrder: refuse while berserk.
        if self.is_berserk(id) {
            return false;
        }
        if !spec.kind.target_optional() && spec.focus.is_none() {
            return false;
        }
        let occ = self.order_bank.occupancy(id);
        if spec.queued {
            if !occ.may_accept(self.order_bank.caps, spec.kind) {
                return false;
            }
            let ready_at = self.tick.saturating_add(QUEUE_GAP_TICKS);
            let sequence = self.order_bank.next_sequence;
            self.order_bank.next_sequence = sequence.saturating_add(1);
            let pending = Pending {
                kind: spec.kind,
                focus: spec.focus,
                ready_at,
                sequence,
            };
            let q = self.order_bank.ensure(id);
            if !q.push(pending) {
                return false;
            }
            self.order_bank.recompute_pending();
            true
        } else {
            // Interrupt: clear ring, cancel harvest marker, execute now.
            if let Some(q) = self.order_bank.find_mut(id) {
                q.clear();
            }
            self.order_bank.recompute_pending();
            self.execute_order(id, spec)
        }
    }

    fn execute_order(&mut self, id: u32, spec: OrderSpec) -> bool {
        match spec.kind {
            OrderKind::Move => self.exec_move(id, spec.focus, false),
            OrderKind::ForceMove => self.exec_move(id, spec.focus, true),
            OrderKind::Attack => self.exec_attack(id, spec.focus, false),
            OrderKind::ForceAttack => self.exec_attack(id, spec.focus, true),
            OrderKind::AttackMove => self.exec_attack_move(id, spec.focus),
            OrderKind::Guard => self.exec_guard(id),
            OrderKind::GuardArea => self.exec_guard_area(id, spec.focus),
            OrderKind::Capture | OrderKind::RepeatCapture => self.exec_capture(id, spec.focus),
            OrderKind::Occupy => self.exec_occupy(id, spec.focus),
            OrderKind::Deploy | OrderKind::DeploySelected => self.exec_deploy(id),
            OrderKind::Stop => self.exec_stop(id),
            OrderKind::Cheer => self.exec_cheer(id),
            OrderKind::Dock => self.exec_dock(id, spec.focus),
            OrderKind::Gather => self.exec_gather(id, spec.focus),
            OrderKind::Repair => self.exec_repair(id, spec.focus),
            OrderKind::Scatter => {
                self.scatter(&[id]);
                self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
                true
            }
            OrderKind::EnterTransport => self.exec_enter_transport(id, spec.focus),
            OrderKind::PlaceBomb => spec.focus.unit().is_some_and(|target| {
                self.can_plant_charge(id, target) && self.exec_attack(id, spec.focus, true)
            }),
        }
    }

    fn exec_move(&mut self, id: u32, focus: OrderFocus, force: bool) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        if x == i32::MIN || y == i32::MIN || x == i32::MAX || y == i32::MAX {
            return false;
        }
        if !self.in_bounds(x, y) {
            return false;
        }
        // Factory / pad Move: change rally point instead of pathing (baseline MoveOrder).
        if let Some(i) = self.index_of(id) {
            if self.units[i].kind == KIND_BASE && self.units[i].hp > 0 {
                self.order_bank.effects.push(OrderEffect::RallyAt {
                    building: id,
                    x,
                    y,
                });
                return true;
            }
        }
        if !force && !self.player_dest_playable(x, y) {
            return false;
        }
        if force {
            self.force_move_one(id, x, y);
        } else {
            self.move_to(&[id], x, y);
        }
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    /// Deploy on a factory crowns primary; otherwise match morph / unload / brace.
    fn exec_deploy(&mut self, id: u32) -> bool {
        if let Some(i) = self.index_of(id) {
            if self.units[i].kind == KIND_BASE && self.units[i].hp > 0 {
                self.order_bank
                    .effects
                    .push(OrderEffect::SetPrimary { building: id });
                return true;
            }
        }
        self.order_bank.effects.push(OrderEffect::Deploy { unit: id });
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        true
    }

    /// Force-move: skip playable-mask rejection; still requires in-bounds.
    fn force_move_one(&mut self, id: u32, x: i32, y: i32) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        if self.units[i].side != SIDE_PLAYER || self.units[i].hp <= 0 || !self.unit_mobile(i) {
            return;
        }
        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        let Some(i) = self.index_of(id) else {
            return;
        };
        self.agents[i].garrison_target = None;
        self.leave_stance(i);
        self.agents[i].order = Order::Move { x, y };
        self.agents[i].retaliate = false;
        self.agents[i].path_outside = true;
        self.agents[i].maneuver = Maneuver::None;
        self.agents[i].sleeping = false;
        self.agents[i].hunting = false;
    }

    fn exec_attack(&mut self, id: u32, focus: OrderFocus, force: bool) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 || target == id {
            return false;
        }
        if !force {
            // Ordinary attack: must be hostile under overlay-aware check.
            if !self.orders_hostile(SIDE_PLAYER, self.units[ti].side) {
                return false;
            }
            self.attack(&[id], target);
        } else {
            self.force_attack_one(id, target);
        }
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    /// Force-attack: any living non-self target (terrain / friendly / hostile).
    fn force_attack_one(&mut self, id: u32, target: u32) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        if self.units[i].side != SIDE_PLAYER || self.units[i].hp <= 0 {
            return;
        }
        let Some(ti) = self.index_of(target) else {
            return;
        };
        if self.units[ti].hp <= 0 {
            return;
        }
        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        let Some(i) = self.index_of(id) else {
            return;
        };
        self.agents[i].garrison_target = None;
        self.agents[i].order = Order::Attack { target };
        self.agents[i].retaliate = false;
        self.agents[i].path_outside = false;
        self.agents[i].maneuver = Maneuver::None;
        self.agents[i].sleeping = false;
        self.agents[i].hunting = false;
    }

    fn exec_attack_move(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        // Targeted attack-move (object under cursor) → force-style attack.
        if let Some(target) = focus.unit() {
            return self.exec_attack(id, OrderFocus::Unit { id: target }, false);
        }
        self.attack_move(&[id], x, y);
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_guard(&mut self, id: u32) -> bool {
        self.guard(&[id]);
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_guard_area(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        if !self.in_bounds(x, y) || !self.player_dest_playable(x, y) {
            return false;
        }
        // Move then hold — Hold is applied after the move lands via queue gap,
        // but for immediate issue we move and stamp Hold when already adjacent.
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let here = self.units[i].x == x && self.units[i].y == y;
        if here {
            self.guard(&[id]);
        } else {
            self.move_to(&[id], x, y);
            if let Some(i) = self.index_of(id) {
                // After move completes, tick_order_queues is not needed: stamp Hold
                // so attack-move style resume becomes area guard once idle.
                if matches!(self.agents[i].order, Order::Move { .. }) {
                    self.agents[i].maneuver = Maneuver::Advance { x, y };
                }
                // Queue a follow-up Guard so Hold engages after arrival.
                let ready_at = self.tick.saturating_add(QUEUE_GAP_TICKS);
                let sequence = self.order_bank.next_sequence;
                self.order_bank.next_sequence = sequence.saturating_add(1);
                let q = self.order_bank.ensure(id);
                let _ = q.push(Pending {
                    kind: OrderKind::Guard,
                    focus: OrderFocus::None,
                    ready_at,
                    sequence,
                });
                self.order_bank.recompute_pending();
            }
        }
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        // Harvester area-guard: resume gather after hold (match binds effect).
        self.order_bank.effects.push(OrderEffect::GatherAt {
            unit: id,
            x,
            y,
        });
        true
    }

    fn exec_capture(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        let ok = self.capture(id, target);
        if ok {
            self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        }
        ok
    }

    fn exec_repair(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        // Engineer repair first; spy infiltrate when repair is rejected.
        if self.repair_building(id, target) {
            self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
            return true;
        }
        if self.infiltrate(id, target) {
            self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
            return true;
        }
        false
    }

    fn exec_occupy(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        let ok = self.garrison(&[id], target);
        if ok {
            self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        }
        ok
    }

    fn exec_enter_transport(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        // Baseline EnterTransportOrder.isAllowed: neither side may be Air-zone.
        if self.agents[ti].mobility == super::MOBILITY_FLY {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.agents[ui].mobility == super::MOBILITY_FLY {
            return false;
        }
        // Approach the carrier; match applies real passenger sizes via Board effect.
        let (x, y) = (self.units[ti].x, self.units[ti].y);
        self.move_to(&[id], x, y);
        self.order_bank.effects.push(OrderEffect::Board {
            unit: id,
            carrier: target,
        });
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_dock(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(dock) = focus.unit() else {
            return false;
        };
        let Some(di) = self.index_of(dock) else {
            return false;
        };
        if self.units[di].hp <= 0 || self.units[di].kind != KIND_BASE {
            return false;
        }
        if !self.orders_allied(SIDE_PLAYER, self.units[di].side)
            && self.units[di].side != SIDE_PLAYER
        {
            return false;
        }
        let (x, y) = (self.units[di].x, self.units[di].y);
        // Sortie craft: dock_sorties; ground units: move to dock cell.
        self.dock_sorties(&[id]);
        if self.living_player(id) {
            if let Some(i) = self.index_of(id) {
                if self.unit_mobile(i) {
                    self.move_to(&[id], x, y);
                }
            }
        }
        self.order_bank.effects.push(OrderEffect::RearmDock {
            unit: id,
            dock,
        });
        self.order_bank.effects.push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_gather(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        if !self.in_bounds(x, y) {
            return false;
        }
        self.move_to(&[id], x, y);
        self.order_bank.effects.push(OrderEffect::GatherAt {
            unit: id,
            x,
            y,
        });
        true
    }

    fn exec_stop(&mut self, id: u32) -> bool {
        self.cancel_unit_orders(&[id]);
        self.stop(&[id]);
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        // Buildings with a rally book reset to the default exit cell (baseline StopOrder).
        if let Some(i) = self.index_of(id) {
            if self.units[i].kind == KIND_BASE && self.units[i].hp > 0 {
                self.order_bank
                    .effects
                    .push(OrderEffect::RallyReset { building: id });
            }
        }
        true
    }

    fn exec_cheer(&mut self, id: u32) -> bool {
        // Single-id path (queued / resolve): still honour shared player cooldown.
        if self.living_player(id) && self.tick < self.order_bank.cheer_ready_at {
            return false;
        }
        if !self.cheer_one(id) {
            return false;
        }
        if self.living_player(id) {
            self.order_bank.cheer_ready_at = self.tick.saturating_add(CHEER_COOLDOWN);
        }
        true
    }

    /// Whether the unit's agent order is Idle (campaign cheer / queue gate).
    pub fn order_is_idle(&self, id: u32) -> bool {
        self.unit_order_idle(id)
    }

    fn living_player(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) => {
                let u = self.units[i];
                u.side == SIDE_PLAYER && u.hp > 0
            }
            None => false,
        }
    }

    /// Idle for queue purposes: agent order is Idle (maneuver may still be Hold/Advance).
    fn unit_order_idle(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        matches!(self.agents[i].order, Order::Idle)
    }
}

/// Resolve which order kind a unit should receive for a clicked focus.
/// Walks fallback priorities when the primary kind is not applicable.
pub fn resolve_order_kind(
    primary: OrderKind,
    unit: &Unit,
    focus: OrderFocus,
    engineer: bool,
    harvester: bool,
    armed: bool,
    can_occupy: bool,
    can_dock: bool,
) -> OrderKind {
    if kind_fits(primary, unit, focus, engineer, harvester, armed, can_occupy, can_dock) {
        return primary;
    }
    for &kind in OrderKind::fallback_priority() {
        if kind == OrderKind::RepeatCapture {
            continue;
        }
        if kind_fits(kind, unit, focus, engineer, harvester, armed, can_occupy, can_dock) {
            return kind;
        }
    }
    if !focus.is_none() {
        OrderKind::Move
    } else {
        OrderKind::Stop
    }
}

fn kind_fits(
    kind: OrderKind,
    unit: &Unit,
    focus: OrderFocus,
    engineer: bool,
    harvester: bool,
    armed: bool,
    can_occupy: bool,
    can_dock: bool,
) -> bool {
    if unit.hp <= 0 {
        return false;
    }
    match kind {
        // Buildings accept Move/ForceMove as rally-point changes.
        OrderKind::Move | OrderKind::ForceMove => focus.cell().is_some(),
        OrderKind::AttackMove | OrderKind::GuardArea => {
            focus.cell().is_some() && unit.kind != KIND_BASE
        }
        OrderKind::Attack | OrderKind::ForceAttack | OrderKind::PlaceBomb => {
            armed && focus.unit().is_some()
        }
        OrderKind::Guard | OrderKind::Scatter => unit.kind != KIND_BASE,
        // Stop is valid for techno (units and buildings — buildings reset rally).
        OrderKind::Stop => true,
        OrderKind::Capture | OrderKind::RepeatCapture => {
            engineer && focus.unit().is_some() && unit.kind == super::KIND_INFANTRY
        }
        OrderKind::Repair => engineer && focus.unit().is_some(),
        OrderKind::Occupy => can_occupy && focus.unit().is_some(),
        OrderKind::EnterTransport => focus.unit().is_some() && unit.kind != KIND_BASE,
        OrderKind::Dock => can_dock && focus.unit().is_some() && unit.kind != KIND_BASE,
        OrderKind::Gather => harvester && focus.cell().is_some(),
        // Deploy on a factory crowns primary; DeploySelected / Cheer stay broadly valid.
        OrderKind::Deploy | OrderKind::DeploySelected | OrderKind::Cheer => true,
    }
}
