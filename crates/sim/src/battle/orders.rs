//! Unit order queues: issue, queue, interrupt, cancel, and execute.
//! Covers every baseline `OrderType`, including force move/attack, attack-move,
//! area guard, designated gather, engineer capture/repair, dock rearm, and
//! runtime alliance intents.
//!
//! Queued work is allocated only for units with pending commands.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use crate::orders::{OrderFocus, OrderKind, OrderSpec};

use super::{Battle, KIND_BASE, Order, SIDE_NEUTRAL, SIDE_PLAYER, Unit, maneuvers::Maneuver};

// Local object interactions have no wire discriminant. Keep the capability
// chosen at issue time so a captured target cannot turn a shot into a repair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QueuedKind {
    Standard(OrderKind),
    /// A patrol leg goes to the back of its owner's queue when consumed.
    Patrol,
    Object(super::MemberAction),
    Entry(super::BuildingUse),
}

/// One queued / in-flight order for a unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Pending {
    kind: QueuedKind,
    focus: OrderFocus,
    /// Shared by all recipients of a single command, even for identical targets.
    sequence: u64,
    /// Relative position within a queued move, preserved across idle checks.
    rank: usize,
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

/// Order bank owned by [`Battle`].
#[derive(Clone, Debug, Default)]
pub struct OrderBank {
    // Iteration order is deterministic even when actors are added out of order.
    units: BTreeMap<u32, VecDeque<Pending>>,
    // Executing a queue head must not interrupt the remaining waypoints.
    advancing: bool,
    scratch: Vec<u32>,
    /// Reused (unit, pending) pairs for [`Battle::tick_order_queues`].
    ready: Vec<(u32, Pending)>,
    /// Zero until the native mission loop takes over command execution.
    pub(super) next_activation: u64,
    /// Mobile units eligible for a mission visit after movement.
    pub(super) unfold_ready: Vec<u32>,
    pub(super) visit_order: Vec<(u64, u32)>,
    /// Previous ground cells for this tick's successful vehicle crossings.
    /// Keep stable IDs because the living roster can be compacted before input.
    pub(super) vacated_ground: Vec<(usize, u32)>,
    effects: Vec<OrderEffect>,
    alliance: Vec<AllianceIntent>,
    /// Packed pairs `(lo, hi)` of allied sides from runtime toggles.
    ally_pairs: Vec<(u8, u8)>,
    next_sequence: u64,
    cheer_ready_at: u32,
    cheer_start: Option<u32>,
    cheering: Vec<u32>,
    cheer_cooldown: Option<u32>,
    pending_total: u32,
}

impl OrderBank {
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

    fn depth(&self, unit: u32) -> u32 {
        // A queue cannot exceed the checked global count.
        self.units.get(&unit).map_or(0, |q| q.len() as u32)
    }

    fn new_sequence(&mut self) -> u64 {
        let next = self.next_sequence;
        self.next_sequence = next.wrapping_add(1);
        next
    }

    fn enqueue(&mut self, id: u32, pending: Pending) -> bool {
        let Some(total) = self.pending_total.checked_add(1) else {
            return false;
        };
        let queue = self.units.entry(id).or_default();
        // Move orders arrive in selection order. Suppress duplicate recipients
        // in this command only, without merging consecutive identical moves.
        if pending.kind == QueuedKind::Standard(OrderKind::Move)
            && queue.back().is_some_and(|p| p.sequence == pending.sequence)
        {
            return false;
        }
        queue.push_back(pending);
        self.pending_total = total;
        true
    }

    fn discard(&mut self, id: u32) {
        if let Some(orders) = self.units.remove(&id) {
            self.pending_total -= orders.len() as u32;
        }
    }

    fn ally_index(a: u8, b: u8) -> (u8, u8) {
        if a <= b { (a, b) } else { (b, a) }
    }

    fn has_ally_pair(&self, a: u8, b: u8) -> bool {
        let key = Self::ally_index(a, b);
        self.ally_pairs.binary_search(&key).is_ok()
    }

    fn set_ally_pair(&mut self, a: u8, b: u8, form: bool) {
        let key = Self::ally_index(a, b);
        match (self.ally_pairs.binary_search(&key), form) {
            (Err(i), true) => self.ally_pairs.insert(i, key),
            (Ok(i), false) => {
                self.ally_pairs.remove(i);
            }
            _ => {}
        }
    }
}

impl Battle {
    /// Shared player cooldown, in simulation ticks.
    pub fn set_cheer_cooldown(&mut self, ticks: u32) {
        self.order_bank.cheer_cooldown = Some(ticks);
    }

    /// Issue one order kind to many units. Returns how many units accepted work.
    ///
    /// Non-queued: clears that unit's queue and executes immediately
    /// (interrupt). Queued: appends behind current work.
    ///
    /// Group Move / ForceMove / AttackMove / Scatter / Attack / ForceAttack /
    /// GuardArea / Gather run as one batch so formation / group-center length is
    /// computed once — never per-unit full-team rescans.
    pub fn issue_player_orders(&mut self, ids: &[u32], spec: OrderSpec) -> u32 {
        if self.winner.is_some() || ids.is_empty() {
            return 0;
        }
        if matches!(
            spec.kind,
            OrderKind::Move
                | OrderKind::ForceMove
                | OrderKind::AttackMove
                | OrderKind::ForceAttack
                | OrderKind::Gather
        ) && spec
            .focus
            .cell()
            .is_some_and(|(x, y)| !self.in_bounds(x, y) || !self.player_dest_playable(x, y))
        {
            return 0;
        }
        let during_descent = matches!(
            spec.kind,
            OrderKind::Move
                | OrderKind::ForceMove
                | OrderKind::AttackMove
                | OrderKind::Deploy
                | OrderKind::DeploySelected
                | OrderKind::Stop
        );
        let mut selected = core::mem::take(&mut self.order_bank.scratch);
        selected.extend(
            ids.iter()
                .copied()
                .filter(|&id| self.player_recipient(id, during_descent) && !self.is_berserk(id)),
        );
        if spec.kind == OrderKind::ForceAttack
            && let OrderFocus::Cell { x, y } = spec.focus
        {
            selected.retain(|&id| self.ground_attack_reach(&[id], x, y).is_some());
        } else if self.has_berth_tracks()
            && (spec.kind == OrderKind::ForceAttack
                || (spec.kind == OrderKind::Attack && spec.queued))
            && let Some(ti) = spec.focus.unit().and_then(|target| self.index_of(target))
        {
            // Filter before queue cancellation. Other members may still drive into range.
            selected.retain(|&id| {
                self.index_of(id)
                    .is_some_and(|ui| self.berth_allows_attack(ui, ti))
            });
        }
        if !(spec.queued && spec.kind == OrderKind::Move) {
            selected.sort_unstable();
            selected.dedup();
        }
        let accepted = if !spec.queued && Self::batches_as_group(spec.kind) {
            self.execute_group_orders(&selected, spec, ids)
        } else {
            let sequence = if spec.queued {
                self.order_bank.new_sequence()
            } else {
                0
            };
            let mut n = 0u32;
            for (rank, &id) in selected.iter().enumerate() {
                if self.accept_one_order(id, spec, sequence, rank) {
                    n += 1;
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
    fn execute_group_orders(&mut self, ids: &[u32], spec: OrderSpec, selection: &[u32]) -> u32 {
        if ids.is_empty() {
            return 0;
        }
        if !spec.kind.target_optional() && spec.focus.is_none() {
            return 0;
        }
        // Attack and Gather resolve eligibility per actor. Only recipients
        // should interrupt their previous work, including pending waypoints.
        if !matches!(spec.kind, OrderKind::Attack | OrderKind::Gather) {
            self.cancel_unit_orders(ids);
        }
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
                self.move_mobile_group(ids, x, y, Some(selection));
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
                if let OrderFocus::Cell { x, y } = spec.focus {
                    if !self.in_bounds(x, y) || !self.player_dest_playable(x, y) {
                        return 0;
                    }
                    self.attack_move(ids, x, y);
                    return self.count_group_moved(ids);
                }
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
                self.order_ids.len() as u32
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
                        self.cancel_unit_orders(&[id]);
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

    /// Issue one immediate order and borrow just the units that can engage.
    /// The host can interrupt their tasks without touching other selected units.
    pub fn order_attack_now(&mut self, ids: &[u32], target: u32) -> &[u32] {
        if self.order_attack(ids, target, false) == 0 {
            return &[];
        }
        &self.order_ids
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
        for &id in ids {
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
        for &id in ids {
            if self.cheer_one(id) {
                accepted = accepted.saturating_add(1);
            }
        }
        if accepted > 0 && all_player {
            self.order_bank.cheer_ready_at = self
                .tick
                .saturating_add(self.order_bank.cheer_cooldown.unwrap_or(300));
        }
        accepted
    }

    /// Idle-only infantry cheer pulse (no cooldown mutate).
    pub fn cheer_age(&self, id: u32) -> Option<u32> {
        let age = self.tick.checked_sub(self.order_bank.cheer_start?)?;
        self.order_bank
            .cheering
            .binary_search(&id)
            .ok()
            .map(|_| age)
    }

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
        if self.order_bank.cheer_start != Some(self.tick) {
            self.order_bank.cheer_start = Some(self.tick);
            self.order_bank.cheering.clear();
        }
        let ids = &mut self.order_bank.cheering;
        if let Err(i) = ids.binary_search(&id) {
            ids.insert(i, id);
        }
        self.order_bank
            .effects
            .push(OrderEffect::Cheer { unit: id });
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
        self.order_bank.set_ally_pair(from, to, form);
        self.order_bank
            .alliance
            .push(AllianceIntent { from, to, form });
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

    /// A new external order interrupts waypoints. Internal execution uses
    /// the same movement helpers but consumes only the queue head.
    pub fn cancel_unit_orders(&mut self, ids: &[u32]) {
        if self.order_bank.advancing || self.order_bank.units.is_empty() {
            return;
        }
        for &id in ids {
            self.order_bank.discard(id);
        }
    }

    /// Attach one mixed selection to the same queue as movement waypoints.
    /// An individual may be entering a building while a teammate shoots it.
    pub fn queue_group_target(&mut self, ids: &[u32], target: u32) -> bool {
        let sequence = self.order_bank.new_sequence();
        let mut added = false;
        for &id in ids {
            if let Some(action) = self.group_pointer(&[id], target) {
                added |= self.order_bank.enqueue(
                    id,
                    Pending {
                        kind: QueuedKind::Object(action),
                        rank: 0,
                        focus: OrderFocus::Unit { id: target },
                        sequence,
                    },
                );
            }
        }
        added
    }

    pub fn queue_facility_entry(&mut self, ids: &[u32], target: u32) -> bool {
        let Some(kind) = self.facility_kind(target) else {
            return false;
        };
        let Some(batch) = self.facility_entrants(ids, target) else {
            return false;
        };
        let sequence = self.order_bank.new_sequence();
        let mut added = false;
        for id in batch {
            added |= self.order_bank.enqueue(
                id,
                Pending {
                    kind: QueuedKind::Entry(kind),
                    rank: 0,
                    focus: OrderFocus::Unit { id: target },
                    sequence,
                },
            );
        }
        added
    }

    fn advance_object_group(&mut self, group: &[(u32, Pending)], ids: &mut Vec<u32>) {
        let Some(target) = group[0].1.focus.unit() else {
            return;
        };
        ids.clear();
        match group[0].1.kind {
            QueuedKind::Object(_) => {
                ids.extend(group.iter().filter_map(|&(id, pending)| {
                    (QueuedKind::Object(self.group_pointer(&[id], target)?) == pending.kind)
                        .then_some(id)
                }));
                if ids.is_empty() {
                    return;
                }
                *ids = self.order_group_target(core::mem::take(ids), target);
            }
            QueuedKind::Entry(kind) if self.facility_kind(target) == Some(kind) => {
                ids.extend(group.iter().map(|&(id, _)| id));
                let Some(batch) = self.facility_entrants(ids, target) else {
                    return;
                };
                if !self.enter(&batch, target, kind) {
                    return;
                }
                *ids = batch;
            }
            _ => return,
        }
        for &unit in ids.iter() {
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit });
        }
    }

    /// Install a ring behind any incoming one-way legs. Each unit advances
    /// independently, but those reaching the same leg together share its
    /// formation. The sequence and storage remain stable across laps.
    pub fn order_patrol(&mut self, ids: &[u32], cells: &[(i32, i32)], queued: bool) -> bool {
        if self.winner.is_some()
            || ids.is_empty()
            || cells.len() < 3
            || cells
                .iter()
                .any(|&(x, y)| !self.in_bounds(x, y) || !self.player_dest_playable(x, y))
            || ids.iter().any(|&id| {
                !self.living_player(id)
                    || self.is_berserk(id)
                    || self
                        .index_of(id)
                        .is_none_or(|i| self.units[i].kind == KIND_BASE)
            })
        {
            return false;
        }
        let Some(count) = cells
            .len()
            .checked_mul(ids.len())
            .and_then(|n| u32::try_from(n).ok())
        else {
            return false;
        };
        if self.order_bank.pending_total.checked_add(count).is_none() {
            return false;
        }
        if !queued {
            self.cancel_unit_orders(ids);
            self.attack_move(ids, cells[0].0, cells[0].1);
        }
        let start = usize::from(!queued);
        for &(x, y) in cells[start..].iter().chain(&cells[..start]) {
            let sequence = self.order_bank.new_sequence();
            for (rank, &id) in ids.iter().enumerate() {
                self.order_bank.enqueue(
                    id,
                    Pending {
                        kind: QueuedKind::Patrol,
                        focus: OrderFocus::Cell { x, y },
                        sequence,
                        rank,
                    },
                );
            }
        }
        true
    }

    /// Advance at most one ready head per idle actor in a simulation step.
    pub fn tick_order_queues(&mut self) {
        if self.winner.is_some() || self.order_bank.units.is_empty() {
            return;
        }
        let mut queues = core::mem::take(&mut self.order_bank.units);
        let mut ready = core::mem::take(&mut self.order_bank.ready);
        ready.clear();
        queues.retain(|&id, queue| {
            if !self.player_recipient(id, true) {
                self.order_bank.pending_total -= queue.len() as u32;
                return false;
            }
            if self.unit_order_idle(id) {
                if let Some(head) = queue.pop_front() {
                    if head.kind == QueuedKind::Patrol {
                        queue.push_back(head);
                    } else {
                        self.order_bank.pending_total -= 1;
                    }
                    ready.push((id, head));
                }
            }
            !queue.is_empty()
        });
        self.order_bank.units = queues;
        if !ready.is_empty() {
            // Keep unrelated orders distinct. Group members that became
            // ready together share a destination spiral or a scatter center.
            ready.sort_unstable_by_key(|(id, p)| (p.sequence, p.rank, *id));
            self.order_bank.advancing = true;
            let mut ids = core::mem::take(&mut self.order_bank.scratch);
            for group in ready.chunk_by(|a, b| a.1.sequence == b.1.sequence) {
                let head = group[0].1;
                let kind = match head.kind {
                    QueuedKind::Standard(kind) => kind,
                    QueuedKind::Patrol => OrderKind::AttackMove,
                    _ => {
                        self.advance_object_group(group, &mut ids);
                        continue;
                    }
                };
                let spec = OrderSpec::immediate(kind, head.focus);
                if matches!(
                    spec.kind,
                    OrderKind::Move | OrderKind::AttackMove | OrderKind::Scatter
                ) {
                    ids.clear();
                    ids.extend(group.iter().map(|&(id, _)| id));
                    self.execute_group_orders(&ids, spec, &ids);
                } else {
                    for &(id, _) in group {
                        self.execute_order(id, spec);
                    }
                }
            }
            ids.clear();
            self.order_bank.scratch = ids;
            self.order_bank.advancing = false;
        }
        ready.clear();
        self.order_bank.ready = ready;
    }

    /// Read-only pending depth for UI / tests.
    pub fn unit_order_depth(&self, id: u32) -> u32 {
        self.order_bank.depth(id)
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

    fn accept_one_order(&mut self, id: u32, spec: OrderSpec, sequence: u64, rank: usize) -> bool {
        if !spec.kind.target_optional() && spec.focus.is_none() {
            return false;
        }
        if spec.queued {
            self.order_bank.enqueue(
                id,
                Pending {
                    kind: QueuedKind::Standard(spec.kind),
                    rank,
                    focus: spec.focus,
                    sequence,
                },
            )
        } else {
            self.cancel_unit_orders(&[id]);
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
                self.order_bank
                    .effects
                    .push(OrderEffect::HarvestStop { unit: id });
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
                self.order_bank
                    .effects
                    .push(OrderEffect::RallyAt { building: id, x, y });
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
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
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
        self.order_bank
            .effects
            .push(OrderEffect::Deploy { unit: id });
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
        if !self.player_controls_at(i) || !self.accepts_move_destination(i) {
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
        self.agents[i].outside_source = super::MoveSource::Player;
        self.agents[i].maneuver = Maneuver::None;
        self.agents[i].sleeping = false;
        self.agents[i].hunting = false;
    }

    fn exec_attack(&mut self, id: u32, focus: OrderFocus, force: bool) -> bool {
        if force && let OrderFocus::Cell { x, y } = focus {
            if !self.order_ground_one(id, x, y) {
                return false;
            }
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
            return true;
        }
        let Some(target) = focus.unit() else {
            return false;
        };
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 || target == id {
            return false;
        }
        // A queued target may have left the installed gun's reach.
        if self.has_berth_tracks()
            && !self
                .index_of(id)
                .is_some_and(|ui| self.berth_allows_attack(ui, ti))
        {
            return false;
        }
        if !force {
            // Ordinary attack: must be hostile under overlay-aware check.
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            if !self.hostile_contact(ui, ti) {
                return false;
            }
            self.attack(&[id], target);
        } else {
            self.force_attack_one(id, target);
        }
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        true
    }

    /// Force-attack: any living non-self target (terrain / friendly / hostile).
    fn force_attack_one(&mut self, id: u32, target: u32) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        if !self.player_controls_at(i) {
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
        self.assign_explicit_attack(i, target);
        self.agents[i].explicit_fire = Some(super::ExplicitFire::Forced(self.units[ti].side));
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
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_guard(&mut self, id: u32) -> bool {
        self.guard(&[id]);
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_guard_area(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        if !self.in_bounds(x, y) || !self.player_dest_playable(x, y) {
            return false;
        }
        // Move then hold when the actor becomes idle,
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
                let sequence = self.order_bank.new_sequence();
                self.order_bank.enqueue(
                    id,
                    Pending {
                        kind: QueuedKind::Standard(OrderKind::Guard),
                        rank: 0,
                        focus: OrderFocus::None,
                        sequence,
                    },
                );
            }
        }
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        // Harvester area-guard: resume gather after hold (match binds effect).
        self.order_bank
            .effects
            .push(OrderEffect::GatherAt { unit: id, x, y });
        true
    }

    fn exec_capture(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        let ok = self.capture(id, target);
        if ok {
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
        }
        ok
    }

    fn exec_repair(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some(target) = focus.unit() else {
            return false;
        };
        // Engineer repair first; spy infiltrate when repair is rejected.
        if self.repair_building(id, target) {
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
            return true;
        }
        if self.infiltrate(id, target) {
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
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
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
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
        if self.agents[ui].mobility == super::MOBILITY_FLY || !self.mutual_order_partners(ui, ti) {
            return false;
        }
        // Approach the carrier; match applies real passenger sizes via Board effect.
        let (x, y) = (self.units[ti].x, self.units[ti].y);
        self.move_to(&[id], x, y);
        self.order_bank.effects.push(OrderEffect::Board {
            unit: id,
            carrier: target,
        });
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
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
        if self.facility_kind(dock) == Some(super::BuildingUse::Service) {
            if !self.enter(&[id], dock, super::BuildingUse::Service) {
                return false;
            }
            self.order_bank
                .effects
                .push(OrderEffect::HarvestStop { unit: id });
            return true;
        }
        // The economy reserves a refinery berth, not the building origin.
        // Finish the current drive segment before recalling or rerouting.
        if self.index_of(id).is_some_and(|i| self.agents[i].worker) {
            self.stop(&[id]);
            self.order_bank
                .effects
                .push(OrderEffect::RearmDock { unit: id, dock });
            return true;
        }
        // Sortie craft: dock_sorties; ground units: move to dock cell.
        self.dock_sorties(&[id]);
        if self.living_player(id) {
            if let Some(i) = self.index_of(id) {
                if self.unit_mobile(i) {
                    self.move_to(&[id], x, y);
                }
            }
        }
        self.order_bank
            .effects
            .push(OrderEffect::RearmDock { unit: id, dock });
        self.order_bank
            .effects
            .push(OrderEffect::HarvestStop { unit: id });
        true
    }

    fn exec_gather(&mut self, id: u32, focus: OrderFocus) -> bool {
        let Some((x, y)) = focus.cell() else {
            return false;
        };
        if !self.in_bounds(x, y) || !self.move_mobile_group(&[id], x, y, None) {
            return false;
        }
        self.pin_resource_target(id, x, y);
        self.order_bank
            .effects
            .push(OrderEffect::GatherAt { unit: id, x, y });
        true
    }

    fn exec_stop(&mut self, id: u32) -> bool {
        let divert = self
            .index_of(id)
            .and_then(|i| self.takeoff_stop_destination(i));
        self.cancel_unit_orders(&[id]);
        self.stop(&[id]);
        if let Some(order) = divert
            && let Some(i) = self.index_of(id)
        {
            self.agents[i].order = order;
        }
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
            self.order_bank.cheer_ready_at = self
                .tick
                .saturating_add(self.order_bank.cheer_cooldown.unwrap_or(300));
        }
        true
    }

    /// Whether the unit's agent order is Idle (campaign cheer / queue gate).
    pub fn order_is_idle(&self, id: u32) -> bool {
        self.unit_order_idle(id)
    }

    fn living_player(&self, id: u32) -> bool {
        self.player_recipient(id, false)
    }

    fn player_recipient(&self, id: u32, during_descent: bool) -> bool {
        match self.index_of(id) {
            Some(i) => {
                self.player_controls_at(i)
                    && self.agents[i].motion.bridge_fall == 0
                    && (during_descent || !self.parachuting_at(i))
                    && !self.offline_at(i)
                    && !self.grip_blocks_action(i)
                    && !self.carried_by_magnet(id)
            }
            None => false,
        }
    }

    /// Snapshot serials only on visits which can compact the active roster.
    /// The caller returns the cleared buffer to the order bank.
    pub(super) fn take_active_visits(&mut self) -> Vec<(u64, u32)> {
        let mut active = core::mem::take(&mut self.order_bank.visit_order);
        active.extend(
            self.units
                .iter()
                .zip(&self.agents)
                .filter(|(u, _)| u.hp > 0)
                .map(|(u, a)| (a.activation, u.id)),
        );
        active.sort_unstable();
        active
    }

    /// Consume one synchronized choice for a house decision. Only call from
    /// the ordered simulation update, never from presentation or previews.
    pub fn next_ai_choice(&mut self, range: core::ops::RangeInclusive<u32>) -> u32 {
        self.scenario_rng.range(range)
    }

    /// A mission visit schedules one simulation deadline. Draw only when
    /// arming a visit, so presentation never advances the scenario stream.
    pub fn next_mission_interval(&mut self, base: u32) -> u32 {
        base.saturating_add(self.scenario_rng.range(0..=2)).max(1)
    }

    /// Grid ownership can transfer ahead of the end of a vehicle track.
    pub fn worker_in_transit(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let a = &self.agents[i];
            a.move_cooldown > 0 && a.motion.stride != 0
        })
    }

    /// Only a plain drive has Move visits. After reserving the last cell,
    /// continue an existing drive until the stride finishes. An idle worker
    /// coasting after Stop must not start a new Move mission.
    pub fn worker_move_active(&self, id: u32, finishing: bool) -> bool {
        self.index_of(id).is_some_and(|i| {
            let a = &self.agents[i];
            a.worker
                && self.units[i].hp > 0
                && !a.sleeping
                && !a.hunting
                && matches!(a.maneuver, Maneuver::None)
                && (matches!(a.order, Order::Move { .. })
                    || (finishing
                        && matches!(a.order, Order::Idle)
                        && a.move_cooldown > 0
                        && a.motion.stride != 0))
        })
    }

    /// A manual route, attack or hold retains control over the worker.
    pub fn worker_order_active(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let a = &self.agents[i];
            !matches!(a.order, Order::Idle)
                || !matches!(a.maneuver, Maneuver::None)
                || a.sleeping
                || (a.move_cooldown > 0 && a.motion.stride != 0)
        })
    }

    /// Idle for queue purposes: agent order is Idle (maneuver may still be Hold/Advance).
    fn unit_order_idle(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 || self.parachuting_at(i) {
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
    if kind_fits(
        primary, unit, focus, engineer, harvester, armed, can_occupy, can_dock,
    ) {
        return primary;
    }
    for &kind in OrderKind::fallback_priority() {
        if kind == OrderKind::RepeatCapture {
            continue;
        }
        if kind_fits(
            kind, unit, focus, engineer, harvester, armed, can_occupy, can_dock,
        ) {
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
        OrderKind::ForceAttack => armed && (focus.unit().is_some() || focus.cell().is_some()),
        OrderKind::Attack | OrderKind::PlaceBomb => armed && focus.unit().is_some(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, default_hp};
    use alloc::vec;

    fn roster(count: u32, kind: u8) -> Battle {
        let mut units: Vec<_> = (1..=count)
            .map(|id| Unit {
                id,
                side: SIDE_PLAYER,
                x: ((id - 1) % 32) as i32,
                y: ((id - 1) / 32) as i32,
                hp: default_hp(kind),
                kind,
            })
            .collect();
        units.push(Unit {
            id: count + 1,
            side: SIDE_ENEMY,
            x: 95,
            y: 95,
            hp: default_hp(KIND_INFANTRY),
            kind: KIND_INFANTRY,
        });
        Battle::new(96, 96, units, vec![false; 96 * 96])
    }

    #[test]
    fn worker_move_excludes_other_orders_and_only_finishes_a_known_drive() {
        let mut b = roster(1, KIND_TANK);
        b.set_worker(1, true);
        b.move_to(&[1], 7, 4);
        assert!(b.worker_move_active(1, false));
        b.agents[0].maneuver = Maneuver::Advance { x: 7, y: 4 };
        assert!(!b.worker_move_active(1, true));
        b.agents[0].maneuver = Maneuver::None;
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(!b.worker_move_active(1, true));
        b.agents[0].order = Order::Idle;
        b.agents[0].move_cooldown = 1;
        b.agents[0].motion.stride = 4;
        assert!(!b.worker_move_active(1, false));
        assert!(b.worker_move_active(1, true));
        b.agents[0].move_cooldown = 0;
        assert!(!b.worker_move_active(1, true));
    }

    fn destinations(b: &Battle, count: u32) -> Vec<(i32, i32)> {
        (1..=count)
            .map(|id| match b.agents[b.index_of(id).unwrap()].order {
                Order::Move { x, y } => (x, y),
                other => panic!("unit {id} did not move: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn occupancy_and_orders_cross_the_sixteen_bit_boundary() {
        let count = 65_537u32;
        let ids: Vec<u32> = (1..=count).collect();
        let mut units: Vec<_> = ids
            .iter()
            .map(|&id| Unit {
                id,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                hp: default_hp(KIND_TANK),
                x: ((id - 1) % 512) as i32,
                y: ((id - 1) / 512) as i32,
            })
            .collect();
        units.push(Unit {
            id: count + 1,
            side: SIDE_ENEMY,
            kind: KIND_TANK,
            x: 511,
            y: 319,
            hp: default_hp(KIND_TANK),
        });
        let mut b = Battle::new(512, 320, units, vec![false; 512 * 320]);
        assert_eq!(b.order_move(&ids, 255, 229, false), count);
        for id in [1, 65_535, 65_536, 65_537] {
            let i = (id - 1) as usize;
            assert_eq!(b.occ[i], id);
            assert!(matches!(b.agents[i].order, Order::Move { .. }));
        }
        assert!(b.set_mobility(count, crate::battle::MOBILITY_FLY));
        b.ensure_occupancy();
        assert_eq!(b.occ[count as usize - 1], 0);
        assert_eq!(b.air_occ[&(count as usize - 1)], count);
    }

    #[test]
    fn full_selection_uses_one_formation_after_filtering() {
        for count in [129, 182, 512] {
            let mut b = roster(count, KIND_TANK);
            let mut ids = vec![count + 1, u32::MAX, count, count];
            ids.extend((1..=count).rev());
            assert_eq!(b.order_move(&ids, 60, 60, false), count);
            let mut cells = destinations(&b, count);
            assert_eq!(cells[0], (60, 60));
            assert!(b.order_is_idle(count + 1));
            assert_eq!(b.order_attack_move(&ids, 60, 60, false), count);
            assert_eq!(destinations(&b, count), cells);
            cells.sort_unstable();
            cells.dedup();
            assert_eq!(cells.len(), count as usize);
            assert_eq!(b.order_attack(&ids, count + 1, false), count);
            for id in 1..=count {
                assert_eq!(
                    b.agents[b.index_of(id).unwrap()].order,
                    Order::Attack { target: count + 1 }
                );
            }
            assert_eq!(b.order_stop(&ids), count);
            assert!((1..=count).all(|id| b.order_is_idle(id)));
        }
    }

    #[test]
    fn attack_only_interrupts_units_able_to_engage() {
        let mut b = roster(182, KIND_TANK);
        let ids: Vec<_> = (1..=182).collect();
        b.agents[127].special.engineer = true;
        assert_eq!(b.order_move(&ids, 55, 60, false), 182);
        assert_eq!(b.order_move(&ids, 64, 65, true), 182);
        let recipients = b.order_attack_now(&ids, 183);
        assert_eq!(recipients.len(), 181);
        assert_eq!(recipients.last(), Some(&182));
        assert!(!recipients.contains(&128));
        assert!(matches!(b.agents[127].order, Order::Move { .. }));
        assert_eq!(b.unit_order_depth(128), 1);
        assert_eq!(b.unit_order_depth(182), 0);
        assert!(b.order_attack_now(&[128], 183).is_empty());
        assert!(b.order_attack_now(&ids, 999).is_empty());
        assert_eq!(b.unit_order_depth(128), 1);
    }

    #[test]
    fn ready_moves_keep_the_formation_and_the_next_waypoint() {
        let ids: Vec<_> = (1..=182).collect();
        let mut b = roster(182, KIND_TANK);
        assert_eq!(b.order_move(&ids, 65, 65, true), 182);
        assert_eq!(b.order_move(&ids, 50, 50, true), 182);
        assert_eq!(b.order_bank.pending_total(), 364);
        b.tick += 1;
        b.tick_order_queues();
        let mut cells = destinations(&b, 182);
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 182);
        assert!(ids.iter().all(|&id| b.unit_order_depth(id) == 1));
        b.tick += 1;
        b.tick_order_queues();
        assert_eq!(b.order_bank.pending_total(), 182);
        assert_eq!(b.order_move(&ids, 40, 40, false), 182);
        assert_eq!(b.order_bank.pending_total(), 0);
        assert!(b.order_bank.units.is_empty());
    }

    #[test]
    fn separate_queued_commands_with_identical_targets_do_not_merge() {
        let mut b = roster(4, KIND_TANK);
        assert_eq!(b.order_move(&[1, 3], 60, 60, true), 2);
        assert_eq!(b.order_move(&[2, 4], 60, 60, true), 2);
        b.tick += 1;
        b.tick_order_queues();
        let cells = destinations(&b, 4);
        assert_eq!(cells[0], cells[1]);
        assert_eq!(cells[2], cells[3]);
        assert_ne!(cells[0], cells[2]);
    }

    #[test]
    fn deep_queue_drains_in_order_past_byte_depth() {
        let mut b = roster(1, KIND_BASE);
        for i in 0..300 {
            assert_eq!(b.order_move(&[1], i % 64, i / 64 + 1, true), 1);
        }
        assert_eq!(b.unit_order_depth(1), 300);
        b.tick += 1;
        for i in 0..300 {
            b.tick_order_queues();
            assert_eq!(
                b.order_effects(),
                &[OrderEffect::RallyAt {
                    building: 1,
                    x: i % 64,
                    y: i / 64 + 1,
                }]
            );
            b.clear_order_effects();
            b.tick += 1;
        }
        assert_eq!(b.order_bank.pending_total(), 0);
        assert!(b.order_bank.units.is_empty());
    }

    #[test]
    fn cyclic_queue_reuses_legs_and_interrupts_only_the_ordered_member() {
        let mut b = roster(3, KIND_TANK);
        let ring = [(22, 22), (30, 24), (34, 31)];
        assert!(b.order_patrol(&[1, 2, 3], &ring, false));
        assert_eq!(b.order_bank.pending_total(), 9);
        let capacity = b.order_bank.units[&1].capacity();
        let first = b.order_bank.units[&1].front().unwrap().sequence;
        for step in 0..300 {
            // Unit 1 arrives earlier than the others, which have not advanced.
            b.agents[0].order = Order::Idle;
            b.tick_order_queues();
            assert_eq!(destinations(&b, 1)[0], ring[(step + 1) % 3]);
            assert!(matches!(b.agents[0].maneuver, Maneuver::Advance { .. }));
            assert_eq!(b.order_bank.pending_total(), 9);
        }
        assert_eq!(b.order_bank.units[&1].capacity(), capacity);
        assert_eq!(b.order_bank.units[&1].front().unwrap().sequence, first);
        assert_eq!(b.order_stop(&[1]), 1);
        assert_eq!(b.unit_order_depth(1), 0);
        assert_eq!(b.unit_order_depth(2), 3);
        assert_eq!(b.order_move(&[2], 9, 12, false), 1);
        b.units[2].side = SIDE_ENEMY;
        b.tick_order_queues();
        assert_eq!(b.order_bank.pending_total(), 0);
    }

    #[test]
    fn invalid_patrol_cannot_replace_an_existing_order_or_leave_partial_legs() {
        let mut b = roster(1, KIND_TANK);
        assert_eq!(b.order_move(&[1], 14, 12, false), 1);
        let before = destinations(&b, 1);
        let points = [(6, 6), (8, 10), (96, 17)];
        assert!(!b.order_patrol(&[1], &points[..2], false));
        assert!(!b.order_patrol(&[1], &points, false));
        assert_eq!(destinations(&b, 1), before);
        assert_eq!(b.order_bank.pending_total(), 0);
    }

    #[test]
    fn lost_ownership_releases_pending_orders() {
        let mut b = roster(3, KIND_TANK);
        assert_eq!(b.order_guard(&[1, 2, 3], true), 3);
        assert_eq!(b.order_guard(&[1, 2, 2, 4], true), 2);
        b.cancel_unit_orders(&[2, 2]);
        assert_eq!(b.order_bank.pending_total(), 3);
        b.units[0].side = SIDE_ENEMY;
        b.units[2].hp = 0;
        b.tick_order_queues();
        assert_eq!(b.order_bank.pending_total(), 0);
    }

    #[test]
    fn cheer_checks_every_recipient_for_effects_and_cooldown() {
        let mut b = roster(182, KIND_INFANTRY);
        let mut ids: Vec<_> = (1..=182).collect();
        b.set_cheer_cooldown(42);
        assert_eq!(b.order_cheer(&ids), 182);
        assert_eq!(b.order_bank.cheer_ready_at, b.tick + 42);
        assert_eq!(
            b.order_effects().last(),
            Some(&OrderEffect::Cheer { unit: 182 })
        );
        assert_eq!(b.order_cheer(&ids), 0);
        ids.push(183);
        assert_eq!(b.order_cheer(&ids), 183);
    }

    #[test]
    fn alliance_intents_and_overlay_keep_every_valid_pair() {
        let mut b = roster(1, KIND_INFANTRY);
        let mut seats = vec![(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)];
        seats.extend((4..=72).map(|id| (id, 0)));
        assert!(b.set_skirmish_teams(&seats));
        for id in (4..=72).rev() {
            assert!(b.toggle_alliance(SIDE_PLAYER, id, true));
            assert!(b.orders_allied(id, SIDE_PLAYER));
        }
        assert_eq!(b.alliance_intents().len(), 69);
        assert!(!b.toggle_alliance(SIDE_PLAYER, SIDE_NEUTRAL, true));
        b.clear_alliance_intents();
        assert!(b.toggle_alliance(4, SIDE_PLAYER, false));
        assert!(b.orders_hostile(SIDE_PLAYER, 4));
        assert!(b.orders_allied(SIDE_PLAYER, 5));
    }
}
