//! Session-facing player order dispatch: ownership, vision, bounds, then sim
//! queues / typed helpers. Applies harvest / wing / board / deploy side effects.
//!
//! # Integrator wiring (outside this card's write set)
//! In `crates/match/src/battle.rs`:
//! - `mod orders;`
//! - Prefer routing new ops through [`dispatch_order`] / [`apply_order_effects`]
//!   from `BattleSession` handlers (move / attack / attackMove / guard / stop /
//!   scatter / capture / board / deploy / …) instead of duplicating interrupt
//!   + detach logic.
//! - After each sim tick batch: `battle.tick_order_queues()` then
//!   `orders::apply_order_effects(session bits…)`.
//! - Parent still owns JSON `Request` variants; this module supplies the bodies.
//!
//! Cross-card hooks not yet on `Harvest` / `Wings` are listed at the bottom.

use std::collections::HashMap;

use rera21_sim::battle::Battle;
use rera21_sim::orders::{ORDER_UNIT_LIMIT, OrderFocus, OrderKind, OrderSpec};

use super::{Rules, UnitMeta};

/// Outcome of one session order dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderResult {
    Ok { accepted: u32 },
    Err(&'static str),
}

impl OrderResult {
    pub fn is_ok(self) -> bool {
        matches!(self, Self::Ok { .. })
    }

    pub fn accepted(self) -> u32 {
        match self {
            Self::Ok { accepted } => accepted,
            Self::Err(_) => 0,
        }
    }

    pub fn err(self) -> Option<&'static str> {
        match self {
            Self::Err(code) => Some(code),
            Self::Ok { .. } => None,
        }
    }
}

/// Static gates shared by every player order (length, ownership, session).
pub fn validate_ids(battle: &Battle, ids: &[u32], width: i32, height: i32) -> Result<(), &'static str> {
    let _ = (width, height);
    if ids.is_empty() || ids.len() > ORDER_UNIT_LIMIT as usize {
        return Err("invalid_request");
    }
    if !player_owned(battle, ids) {
        return Err("invalid_request");
    }
    Ok(())
}

/// Whether every id is a living player unit (same gate as legacy handlers).
pub fn player_owned(battle: &Battle, ids: &[u32]) -> bool {
    for &id in ids {
        let Some(unit) = battle.units().iter().find(|u| u.id == id) else {
            return false;
        };
        if unit.side != 0 || unit.hp <= 0 {
            return false;
        }
    }
    true
}

/// Cell inside the session map.
pub fn in_map(x: i32, y: i32, width: i32, height: i32) -> bool {
    x >= 0 && y >= 0 && x < width && y < height
}

/// Vision gate for an object target when shroud is active.
pub fn target_explored(
    battle: &Battle,
    target: u32,
    explored: Option<&dyn Fn(i32, i32) -> bool>,
) -> bool {
    let Some(probe) = explored else {
        return true;
    };
    battle
        .units()
        .iter()
        .any(|u| u.id == target && u.hp > 0 && probe(u.x, u.y))
}

/// Dispatch a typed order through the sim order bank / helpers.
pub fn dispatch_order(
    battle: &mut Battle,
    ids: &[u32],
    kind: OrderKind,
    focus: OrderFocus,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    if let Err(code) = validate_ids(battle, ids, width, height) {
        return OrderResult::Err(code);
    }
    if let Some((x, y)) = focus.cell() {
        if !in_map(x, y, width, height) {
            return OrderResult::Err("invalid_request");
        }
    }
    let spec = OrderSpec {
        kind,
        focus,
        queued,
    };
    let accepted = battle.issue_player_orders(ids, spec);
    if accepted == 0 {
        return OrderResult::Err("invalid_request");
    }
    OrderResult::Ok { accepted }
}

/// Move / force-move.
pub fn dispatch_move(
    battle: &mut Battle,
    ids: &[u32],
    x: i32,
    y: i32,
    force: bool,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    let kind = if force {
        OrderKind::ForceMove
    } else {
        OrderKind::Move
    };
    dispatch_order(
        battle,
        ids,
        kind,
        OrderFocus::Cell { x, y },
        queued,
        width,
        height,
    )
}

/// Attack / force-attack.
pub fn dispatch_attack(
    battle: &mut Battle,
    ids: &[u32],
    target: u32,
    force: bool,
    queued: bool,
    width: i32,
    height: i32,
    explored: Option<&dyn Fn(i32, i32) -> bool>,
) -> OrderResult {
    if let Err(code) = validate_ids(battle, ids, width, height) {
        return OrderResult::Err(code);
    }
    if !force {
        // Ordinary attack requires a hostile living target under overlay rules.
        let Some(tgt) = battle.units().iter().find(|u| u.id == target && u.hp > 0) else {
            return OrderResult::Err("invalid_request");
        };
        if !battle.orders_hostile(0, tgt.side) {
            return OrderResult::Err("invalid_request");
        }
        if !target_explored(battle, target, explored) {
            return OrderResult::Err("invalid_request");
        }
    } else {
        let Some(_) = battle.units().iter().find(|u| u.id == target && u.hp > 0) else {
            return OrderResult::Err("invalid_request");
        };
        if !target_explored(battle, target, explored) {
            return OrderResult::Err("invalid_request");
        }
    }
    let kind = if force {
        OrderKind::ForceAttack
    } else {
        OrderKind::Attack
    };
    dispatch_order(
        battle,
        ids,
        kind,
        OrderFocus::Unit { id: target },
        queued,
        width,
        height,
    )
}

/// Attack-move (optional object under cursor upgrades to attack).
pub fn dispatch_attack_move(
    battle: &mut Battle,
    ids: &[u32],
    x: i32,
    y: i32,
    target: Option<u32>,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    let focus = match target {
        Some(id) => OrderFocus::CellUnit { x, y, id },
        None => OrderFocus::Cell { x, y },
    };
    dispatch_order(
        battle,
        ids,
        OrderKind::AttackMove,
        focus,
        queued,
        width,
        height,
    )
}

/// Hold-ground or area guard.
pub fn dispatch_guard(
    battle: &mut Battle,
    ids: &[u32],
    area: Option<(i32, i32)>,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    match area {
        Some((x, y)) => dispatch_order(
            battle,
            ids,
            OrderKind::GuardArea,
            OrderFocus::Cell { x, y },
            queued,
            width,
            height,
        ),
        None => dispatch_order(
            battle,
            ids,
            OrderKind::Guard,
            OrderFocus::None,
            queued,
            width,
            height,
        ),
    }
}

/// Stop — clears queues and harvest.
pub fn dispatch_stop(
    battle: &mut Battle,
    ids: &[u32],
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::Stop,
        OrderFocus::None,
        false,
        width,
        height,
    )
}

/// Designated gather (ore cell).
pub fn dispatch_gather(
    battle: &mut Battle,
    ids: &[u32],
    x: i32,
    y: i32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::Gather,
        OrderFocus::Cell { x, y },
        queued,
        width,
        height,
    )
}

/// Engineer capture / repeat-capture.
pub fn dispatch_capture(
    battle: &mut Battle,
    id: u32,
    target: u32,
    repeat: bool,
    queued: bool,
    width: i32,
    height: i32,
    explored: Option<&dyn Fn(i32, i32) -> bool>,
) -> OrderResult {
    if let Err(code) = validate_ids(battle, &[id], width, height) {
        return OrderResult::Err(code);
    }
    if !target_explored(battle, target, explored) {
        return OrderResult::Err("invalid_capture");
    }
    let kind = if repeat {
        OrderKind::RepeatCapture
    } else {
        OrderKind::Capture
    };
    dispatch_order(
        battle,
        &[id],
        kind,
        OrderFocus::Unit { id: target },
        queued,
        width,
        height,
    )
}

/// Engineer repair or spy infiltrate (sim tries repair then infiltrate).
pub fn dispatch_engineer_repair(
    battle: &mut Battle,
    id: u32,
    target: u32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        &[id],
        OrderKind::Repair,
        OrderFocus::Unit { id: target },
        queued,
        width,
        height,
    )
}

/// Dock / rearm (wing ammo, ground depot, or harvester return-ore pad).
pub fn dispatch_dock_rearm(
    battle: &mut Battle,
    ids: &[u32],
    dock: u32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::Dock,
        OrderFocus::Unit { id: dock },
        queued,
        width,
        height,
    )
}

/// Aircraft / pad reload — same Dock order path (baseline DockOrder + hangar reload).
pub fn dispatch_reload(
    battle: &mut Battle,
    ids: &[u32],
    dock: u32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_dock_rearm(battle, ids, dock, queued, width, height)
}

/// Enter transport / load passengers.
///
/// Rejects Air-zone carriers / passengers up front (baseline EnterTransportOrder);
/// sim [`Battle::board`] also refuses flying hosts for the player API.
pub fn dispatch_load(
    battle: &mut Battle,
    ids: &[u32],
    carrier: u32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    if let Err(code) = validate_ids(battle, ids, width, height) {
        return OrderResult::Err(code);
    }
    if !player_owned(battle, &[carrier]) {
        return OrderResult::Err("invalid_request");
    }
    for &id in ids {
        if battle.enter_transport_air_blocked(id, carrier) {
            return OrderResult::Err("invalid_request");
        }
    }
    dispatch_order(
        battle,
        ids,
        OrderKind::EnterTransport,
        OrderFocus::Unit { id: carrier },
        queued,
        width,
        height,
    )
}

/// Deploy one unit (morph / brace / unload) or crown a factory as primary.
pub fn dispatch_deploy(
    battle: &mut Battle,
    id: u32,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        &[id],
        OrderKind::Deploy,
        OrderFocus::None,
        false,
        width,
        height,
    )
}

/// Deploy-selected across a multi-select set.
pub fn dispatch_deploy_selected(
    battle: &mut Battle,
    ids: &[u32],
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::DeploySelected,
        OrderFocus::None,
        false,
        width,
        height,
    )
}

/// Explicit factory rally (Move on a KIND_BASE producer).
pub fn dispatch_rally(
    battle: &mut Battle,
    building: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_move(battle, &[building], x, y, false, false, width, height)
}

/// Crown a factory building as primary for its production class (Deploy on KIND_BASE).
pub fn dispatch_set_primary(
    battle: &mut Battle,
    building: u32,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_deploy(battle, building, width, height)
}

/// Scatter.
pub fn dispatch_scatter(
    battle: &mut Battle,
    ids: &[u32],
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::Scatter,
        OrderFocus::None,
        queued,
        width,
        height,
    )
}

/// Occupy / garrison a building.
pub fn dispatch_occupy(
    battle: &mut Battle,
    ids: &[u32],
    target: u32,
    queued: bool,
    width: i32,
    height: i32,
) -> OrderResult {
    dispatch_order(
        battle,
        ids,
        OrderKind::Occupy,
        OrderFocus::Unit { id: target },
        queued,
        width,
        height,
    )
}

/// Infantry cheer (shared cooldown latch in sim; one pass for the selection).
pub fn dispatch_cheer(
    battle: &mut Battle,
    ids: &[u32],
    width: i32,
    height: i32,
) -> OrderResult {
    if let Err(code) = validate_ids(battle, ids, width, height) {
        return OrderResult::Err(code);
    }
    let accepted = battle.order_cheer(ids);
    if accepted == 0 {
        return OrderResult::Err("invalid_request");
    }
    OrderResult::Ok { accepted }
}

/// Diplomacy toggle via sim overlay + intent drain.
pub fn dispatch_alliance(battle: &mut Battle, from: u8, to: u8, form: bool) -> OrderResult {
    if battle.toggle_alliance(from, to, form) {
        OrderResult::Ok { accepted: 1 }
    } else {
        OrderResult::Err("invalid_request")
    }
}

/// Hooks for [`apply_order_effects_full`]. Factory fields may be no-ops until wired.
pub struct OrderEffectHooks<'a> {
    pub interrupt_harvest: &'a mut dyn FnMut(&[u32], u32),
    pub gather_at: &'a mut dyn FnMut(u32, i32, i32, u32),
    pub rearm_dock: &'a mut dyn FnMut(u32, u32),
    /// Player board — must call [`Battle::board`] (rejects flying carriers).
    pub board: &'a mut dyn FnMut(u32, u32),
    /// Soft deploy / unload path (Gunner keep-last); force clear uses deploy helpers.
    pub deploy: &'a mut dyn FnMut(u32),
    pub set_rally: &'a mut dyn FnMut(u32, i32, i32),
    pub set_primary: &'a mut dyn FnMut(u32),
    pub reset_rally: &'a mut dyn FnMut(u32),
}

/// Legacy five-hook drain (current parent call site).
/// Factory rally / primary are dropped here — parent should switch to
/// [`apply_order_effects_full`] with Factory hooks.
pub fn apply_order_effects(
    battle: &mut Battle,
    tick: u32,
    interrupt_harvest: &mut dyn FnMut(&[u32], u32),
    gather_at: &mut dyn FnMut(u32, i32, i32, u32),
    rearm_dock: &mut dyn FnMut(u32, u32),
    board: &mut dyn FnMut(u32, u32),
    deploy: &mut dyn FnMut(u32),
) {
    let mut nop_rally = |_b: u32, _x: i32, _y: i32| {};
    let mut nop_primary = |_b: u32| {};
    let mut nop_reset = |_b: u32| {};
    apply_order_effects_full(
        battle,
        tick,
        &mut OrderEffectHooks {
            interrupt_harvest,
            gather_at,
            rearm_dock,
            board,
            deploy,
            set_rally: &mut nop_rally,
            set_primary: &mut nop_primary,
            reset_rally: &mut nop_reset,
        },
    );
}

/// Full drain including factory rally / primary.
///
/// Parent wiring:
/// - `gather_at` → `Harvest::gather_at(battle, &[unit], x, y, tick)`
/// - `rearm_dock` → `Harvest::dock_at(battle, rules, meta, &[unit], dock, tick)`
/// - `set_rally` → `Factory::set_rally`
/// - `set_primary` → class slot + `Factory::set_primary_factory`
/// - `reset_rally` → `default_rally_for` + `set_rally`
pub fn apply_order_effects_full(
    battle: &mut Battle,
    tick: u32,
    hooks: &mut OrderEffectHooks<'_>,
) {
    use rera21_sim::battle::OrderEffect;

    let snap: Vec<OrderEffect> = battle.order_effects().to_vec();
    battle.clear_order_effects();
    let mut stop_ids: Vec<u32> = Vec::new();
    for effect in snap {
        match effect {
            OrderEffect::HarvestStop { unit } => stop_ids.push(unit),
            OrderEffect::GatherAt { unit, x, y } => (hooks.gather_at)(unit, x, y, tick),
            OrderEffect::RearmDock { unit, dock } => (hooks.rearm_dock)(unit, dock),
            OrderEffect::Board { unit, carrier } => (hooks.board)(unit, carrier),
            OrderEffect::Deploy { unit } => (hooks.deploy)(unit),
            OrderEffect::Cheer { .. } => {}
            OrderEffect::RallyAt { building, x, y } => (hooks.set_rally)(building, x, y),
            OrderEffect::SetPrimary { building } => (hooks.set_primary)(building),
            OrderEffect::RallyReset { building } => (hooks.reset_rally)(building),
        }
    }
    if !stop_ids.is_empty() {
        stop_ids.sort_unstable();
        stop_ids.dedup();
        (hooks.interrupt_harvest)(&stop_ids, tick);
    }
}

/// Resolve primary kind with fallback priorities using session techno flags.
pub fn resolve_for_unit(
    primary: OrderKind,
    battle: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    id: u32,
    focus: OrderFocus,
) -> OrderKind {
    let Some(unit) = battle.units().iter().find(|u| u.id == id).copied() else {
        return OrderKind::Stop;
    };
    let techno = meta
        .get(&id)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|tid| rules.and_then(|r| r.get(tid)));
    let engineer = techno.is_some_and(|t| t.special.engineer);
    let harvester = techno.is_some_and(|t| t.harvester);
    let armed = techno
        .map(|t| t.primary.is_some() || t.secondary.is_some())
        .unwrap_or(true);
    let can_occupy = techno.is_some_and(|t| t.quarters.occupier);
    let can_dock = true;
    rera21_sim::battle::resolve_order_kind(
        primary,
        &unit,
        focus,
        engineer,
        harvester,
        armed,
        can_occupy,
        can_dock,
    )
}

/// Proxy for UI target lines.
pub fn player_order_target(
    battle: &Battle,
    id: u32,
) -> Option<rera21_sim::battle::OrderTarget> {
    battle.player_order_target(id)
}

/*
Parent-file call sites still required (do not edit here):

crates/sim/src/battle.rs
  - mod orders; field order_bank; pub use OrderBank / OrderEffect / …
  - tick_order_queues(); cancel_unit_orders(ids);

crates/match/src/battle.rs
  - Request handlers → orders::dispatch_* (force / gather / dock / reload /
    load / deploy / rally / set_primary / alliance / …)
  - After step: tick_order_queues(); apply_order_effects_full(&mut OrderEffectHooks { … })
    (legacy apply_order_effects drops factory intents)
  - gather_at → Harvest::gather_at(battle, &[id], x, y, tick)
  - rearm_dock → Harvest::dock_at(battle, rules, meta, &[id], dock, tick)
  - set_rally / reset_rally / set_primary → Factory::{set_rally, set_primary_factory}

crates/match/src/battle/harvest.rs / wings.rs / factory.rs (cross-card)
  - honour GatherAt / RearmDock / RallyAt / SetPrimary / RallyReset / Deploy
*/
