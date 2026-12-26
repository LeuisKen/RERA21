//! Session-facing player order dispatch: ownership, vision, bounds, then sim
//! queues / typed helpers. Applies harvest / wing / board / deploy side effects.

use rera21_sim::battle::Battle;
use rera21_sim::orders::{OrderFocus, OrderKind, OrderSpec};

use super::player_owned;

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

    pub fn err(self) -> Option<&'static str> {
        match self {
            Self::Err(code) => Some(code),
            Self::Ok { .. } => None,
        }
    }
}

/// Static gates shared by every player order (length, ownership, session).
pub fn validate_ids(
    battle: &Battle,
    ids: &[u32],
    width: i32,
    height: i32,
) -> Result<(), &'static str> {
    let _ = (width, height);
    if ids.is_empty() {
        return Err("invalid_request");
    }
    if !player_owned(battle, ids) {
        return Err("invalid_request");
    }
    Ok(())
}

/// Cell inside the session map.
pub fn in_map(x: i32, y: i32, width: i32, height: i32) -> bool {
    x >= 0 && y >= 0 && x < width && y < height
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
pub fn dispatch_stop(battle: &mut Battle, ids: &[u32], width: i32, height: i32) -> OrderResult {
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
    pub interrupt_harvest: &'a mut dyn FnMut(u32),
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

/// Full drain including factory rally / primary.
///
/// Parent wiring:
/// - `gather_at` → `Harvest::gather_at(battle, &[unit], x, y, tick)`
/// - `rearm_dock` → `Harvest::dock_at` for the batch of actor / dock pairs.
/// - `set_rally` → `Factory::set_rally`
/// - `set_primary` → class slot + `Factory::set_primary_factory`
/// - `reset_rally` → `default_rally_for` + `set_rally`
pub fn apply_order_effects_full(battle: &mut Battle, tick: u32, hooks: &mut OrderEffectHooks<'_>) {
    use rera21_sim::battle::OrderEffect;

    for &effect in battle.order_effects() {
        match effect {
            OrderEffect::HarvestStop { unit } => (hooks.interrupt_harvest)(unit),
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
    battle.clear_order_effects();
}
