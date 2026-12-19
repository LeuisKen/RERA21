//! Player action decode / queue / apply for the battle session.
//! Mirrors baseline `ActionType` + `ActionQueue` / `LocalSkirmishActionQueue`
//! and routes `OrderUnits` / `ToggleAlliance` into [`super::orders`].
//!
//! # Integrator wiring (outside this card's write set)
//! In `crates/match/src/battle.rs`:
//! - `mod actions;`
//! - Hold `actions::SessionActions` on `BattleSession` (or process one-shot)
//! - Each network / UI turn: `session_actions.push_*` then
//!   `session_actions.dequeue_and_apply(&mut ApplyCtx { … })`
//! - Map JSON `Request` variants onto `PlayerAction` where appropriate
//! - Production `UpdateQueue` continues to use `Factory` (this module only
//!   validates / admits quantities)

use rera21_sim::battle::Battle;
use rera21_sim::orders::admission::{Limits, QueueUpdate, admit_queue_update};
use rera21_sim::orders::batch::{ActionBatch, ActorQueue};
use rera21_sim::orders::undo::UndoLog;
use rera21_sim::orders::{
    ActionKind, ORDER_UNIT_LIMIT, OrderFocus, OrderKind, OrderSpec,
};

use super::orders::{
    OrderResult, dispatch_alliance, dispatch_order, dispatch_stop, player_owned,
};

/// Soft cap on pending actions per local skirmish actor.
const ACTION_QUEUE_CAP: usize = 256;

/// Decoded player action (strong types — no script objects).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlayerAction {
    NoAction,
    OrderUnits {
        kind: OrderKind,
        focus: OrderFocus,
        queued: bool,
        ids: Vec<u32>,
    },
    ToggleAlliance {
        to_side: u8,
        form: bool,
    },
    UpdateQueue {
        queue_type: u8,
        update: QueueUpdate,
        /// Techno index / name key resolved by parent Factory.
        item_key: u32,
        quantity: u32,
    },
    SelectUnits {
        ids: Vec<u32>,
    },
    PlaceBuilding {
        x: i32,
        y: i32,
        type_key: u32,
    },
    SellObject {
        id: u32,
    },
    ToggleRepair {
        id: u32,
        enable: bool,
    },
    ActivateSuperWeapon {
        key: u32,
        x: i32,
        y: i32,
    },
    PingLocation {
        x: i32,
        y: i32,
    },
    ResignGame,
    DropPlayer {
        side: u8,
    },
    ObserveGame,
    DebugCommand {
        code: u32,
    },
    RaceInput {
        code: u32,
    },
    SetTestFullMap {
        enable: bool,
    },
}

impl PlayerAction {
    pub fn kind(&self) -> ActionKind {
        match self {
            Self::NoAction => ActionKind::NoAction,
            Self::DropPlayer { .. } => ActionKind::DropPlayer,
            Self::ObserveGame => ActionKind::ObserveGame,
            Self::ResignGame => ActionKind::ResignGame,
            Self::DebugCommand { .. } => ActionKind::DebugCommand,
            Self::PlaceBuilding { .. } => ActionKind::PlaceBuilding,
            Self::SellObject { .. } => ActionKind::SellObject,
            Self::ToggleRepair { .. } => ActionKind::ToggleRepair,
            Self::SelectUnits { .. } => ActionKind::SelectUnits,
            Self::OrderUnits { .. } => ActionKind::OrderUnits,
            Self::UpdateQueue { .. } => ActionKind::UpdateQueue,
            Self::ToggleAlliance { .. } => ActionKind::ToggleAlliance,
            Self::ActivateSuperWeapon { .. } => ActionKind::ActivateSuperWeapon,
            Self::PingLocation { .. } => ActionKind::PingLocation,
            Self::RaceInput { .. } => ActionKind::RaceInput,
            Self::SetTestFullMap { .. } => ActionKind::SetTestFullMap,
        }
    }
}

/// Compact OrderUnits payload (baseline encode/decode layout).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderUnitsPayload {
    pub order_type: u8,
    pub queued: bool,
    pub has_target: bool,
    pub rx: u16,
    pub ry: u16,
    pub object_id: Option<u32>,
}

impl OrderUnitsPayload {
    /// Decode baseline OrderUnits bytes: type, flags, optional tile/queue/object.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return None;
        }
        let order_type = bytes[0];
        let flags = *bytes.get(1).unwrap_or(&0);
        if flags == 0 {
            return Some(Self {
                order_type,
                queued: false,
                has_target: false,
                rx: 0,
                ry: 0,
                object_id: None,
            });
        }
        if bytes.len() < 6 {
            return None;
        }
        let rx = u16::from_le_bytes([bytes[2], bytes[3]]);
        let ry = u16::from_le_bytes([bytes[4], bytes[5]]);
        let mut queued = false;
        let mut object_id = None;
        let mut pos = 6usize;
        if flags > 2 {
            queued = *bytes.get(pos).unwrap_or(&0) != 0;
            pos += 1;
        }
        if flags > 3 {
            if bytes.len() < pos + 4 {
                return None;
            }
            object_id = Some(u32::from_le_bytes([
                bytes[pos],
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
            ]));
        }
        Some(Self {
            order_type,
            queued,
            has_target: true,
            rx,
            ry,
            object_id,
        })
    }

    /// Encode to the baseline wire layout (max 11 bytes).
    pub fn encode(self) -> [u8; 11] {
        let mut out = [0u8; 11];
        out[0] = self.order_type;
        if !self.has_target {
            return out;
        }
        let mut flags = 2u8;
        out[2] = self.rx.to_le_bytes()[0];
        out[3] = self.rx.to_le_bytes()[1];
        out[4] = self.ry.to_le_bytes()[0];
        out[5] = self.ry.to_le_bytes()[1];
        let mut pos = 6usize;
        if self.queued || self.object_id.is_some() {
            out[pos] = u8::from(self.queued);
            pos += 1;
            flags += 1;
        }
        if let Some(id) = self.object_id {
            let b = id.to_le_bytes();
            out[pos..pos + 4].copy_from_slice(&b);
            flags += 1;
        }
        out[1] = flags;
        out
    }

    pub fn focus(self) -> OrderFocus {
        if !self.has_target {
            return OrderFocus::None;
        }
        let x = i32::from(self.rx);
        let y = i32::from(self.ry);
        match self.object_id {
            Some(id) => OrderFocus::CellUnit { x, y, id },
            None => OrderFocus::Cell { x, y },
        }
    }

    pub fn order_kind(self) -> Option<OrderKind> {
        OrderKind::from_u8(self.order_type)
    }
}

/// Alliance toggle wire payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AlliancePayload {
    pub player_id: u8,
    pub toggle: bool,
}

impl AlliancePayload {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 2 {
            return None;
        }
        Some(Self {
            player_id: bytes[0],
            toggle: bytes[1] != 0,
        })
    }

    pub fn encode(self) -> [u8; 2] {
        [self.player_id, u8::from(self.toggle)]
    }
}

/// Session action bag: attributed queue + undo log + selection scratch.
pub struct SessionActions {
    queue: ActorQueue<PlayerAction>,
    undo: UndoLog,
    /// Last SelectUnits set (reused by OrderUnits when ids omitted).
    selection: Vec<u32>,
    /// Issuing side for alliance / ownership (default player 0).
    side: u8,
}

impl SessionActions {
    pub fn new(side: u8) -> Self {
        Self {
            queue: ActorQueue::new(u16::from(side)),
            undo: UndoLog::new(),
            selection: Vec::new(),
            side,
        }
    }

    pub fn set_side(&mut self, side: u8) {
        self.side = side;
        self.queue.set_actor(u16::from(side));
    }

    pub fn selection(&self) -> &[u32] {
        &self.selection
    }

    pub fn push(&mut self, action: PlayerAction) -> bool {
        let actor = u16::from(self.side);
        let select = match &action {
            PlayerAction::SelectUnits { ids } => Some(ids.clone()),
            _ => None,
        };
        if !self.queue.push_for_limited(actor, action, ACTION_QUEUE_CAP) {
            return false;
        }
        if let Some(ids) = select {
            self.selection = ids;
            if self.selection.len() > ORDER_UNIT_LIMIT as usize {
                self.selection.truncate(ORDER_UNIT_LIMIT as usize);
            }
        }
        let _ = self.undo.push(actor);
        true
    }

    pub fn push_order_units(
        &mut self,
        kind: OrderKind,
        focus: OrderFocus,
        queued: bool,
        ids: &[u32],
    ) -> bool {
        let mut owned = ids.to_vec();
        if owned.is_empty() {
            owned.extend_from_slice(&self.selection);
        }
        if owned.len() > ORDER_UNIT_LIMIT as usize {
            owned.truncate(ORDER_UNIT_LIMIT as usize);
        }
        self.push(PlayerAction::OrderUnits {
            kind,
            focus,
            queued,
            ids: owned,
        })
    }

    pub fn push_alliance(&mut self, to_side: u8, form: bool) -> bool {
        self.push(PlayerAction::ToggleAlliance { to_side, form })
    }

    pub fn push_gather(&mut self, x: i32, y: i32, queued: bool, ids: &[u32]) -> bool {
        self.push_order_units(OrderKind::Gather, OrderFocus::Cell { x, y }, queued, ids)
    }

    pub fn push_dock_rearm(&mut self, dock: u32, queued: bool, ids: &[u32]) -> bool {
        self.push_order_units(
            OrderKind::Dock,
            OrderFocus::Unit { id: dock },
            queued,
            ids,
        )
    }

    pub fn push_reload(&mut self, dock: u32, queued: bool, ids: &[u32]) -> bool {
        self.push_dock_rearm(dock, queued, ids)
    }

    pub fn push_load(&mut self, carrier: u32, queued: bool, ids: &[u32]) -> bool {
        self.push_order_units(
            OrderKind::EnterTransport,
            OrderFocus::Unit { id: carrier },
            queued,
            ids,
        )
    }

    pub fn push_deploy(&mut self, id: u32) -> bool {
        self.push_order_units(OrderKind::Deploy, OrderFocus::None, false, &[id])
    }

    pub fn push_deploy_selected(&mut self, ids: &[u32]) -> bool {
        self.push_order_units(OrderKind::DeploySelected, OrderFocus::None, false, ids)
    }

    pub fn push_rally(&mut self, building: u32, x: i32, y: i32) -> bool {
        self.push_order_units(
            OrderKind::Move,
            OrderFocus::Cell { x, y },
            false,
            &[building],
        )
    }

    pub fn push_set_primary(&mut self, building: u32) -> bool {
        self.push_deploy(building)
    }

    pub fn push_force_move(&mut self, x: i32, y: i32, queued: bool, ids: &[u32]) -> bool {
        self.push_order_units(OrderKind::ForceMove, OrderFocus::Cell { x, y }, queued, ids)
    }

    pub fn push_force_attack(&mut self, target: u32, queued: bool, ids: &[u32]) -> bool {
        self.push_order_units(
            OrderKind::ForceAttack,
            OrderFocus::Unit { id: target },
            queued,
            ids,
        )
    }

    pub fn push_repair(&mut self, engineer: u32, target: u32, queued: bool) -> bool {
        self.push_order_units(
            OrderKind::Repair,
            OrderFocus::Unit { id: target },
            queued,
            &[engineer],
        )
    }

    /// Undo last action for this side (queue tip only).
    pub fn undo_last(&mut self) -> Option<PlayerAction> {
        let actor = u16::from(self.side);
        let _ = self.undo.undo(actor)?;
        self.queue.dequeue_last(Some(actor))
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.undo.clear();
    }

    pub fn pending_len(&self) -> usize {
        self.queue.pending_len()
    }

    /// Drain and apply every pending action through `ctx`.
    pub fn dequeue_and_apply(&mut self, ctx: &mut ApplyCtx<'_>) -> ApplySummary {
        let mut summary = ApplySummary::default();
        // Move attributed entries into a reusable local batch.
        let mut ready: ActionBatch<PlayerAction> = ActionBatch::new();
        for entry in self.queue.dequeue_attributed() {
            ready.push(entry.action.clone());
        }
        let actions = ready.dequeue_all();
        for action in actions.iter() {
            match apply_one(action, ctx) {
                ApplyOne::Ok => summary.applied = summary.applied.saturating_add(1),
                ApplyOne::Rejected => summary.rejected = summary.rejected.saturating_add(1),
                ApplyOne::HandledExtern => summary.external = summary.external.saturating_add(1),
            }
        }
        summary
    }
}

/// Mutable session surface required to apply actions.
pub struct ApplyCtx<'a> {
    pub battle: &'a mut Battle,
    pub width: i32,
    pub height: i32,
    pub side: u8,
    /// Production remaining-slot limits (parent fills from Factory view).
    pub production_limits: Limits,
    /// Parent applies place / sell / repair / support / resign.
    pub external: &'a mut dyn ExternalActions,
}

/// Hooks the match parent already owns (factory, support, settlement).
pub trait ExternalActions {
    fn place_building(&mut self, x: i32, y: i32, type_key: u32) -> bool;
    fn sell_object(&mut self, id: u32) -> bool;
    fn toggle_repair(&mut self, id: u32, enable: bool) -> bool;
    fn activate_support(&mut self, key: u32, x: i32, y: i32) -> bool;
    fn update_production(
        &mut self,
        queue_type: u8,
        update: QueueUpdate,
        item_key: u32,
        quantity: u32,
    ) -> bool;
    fn resign(&mut self) -> bool;
    fn drop_player(&mut self, side: u8) -> bool;
    fn ping(&mut self, x: i32, y: i32);
    fn set_test_full_map(&mut self, enable: bool);
    fn debug_command(&mut self, code: u32);
    fn race_input(&mut self, code: u32);
}

/// No-op external hooks for tests / partial wiring.
pub struct NopExternal;

impl ExternalActions for NopExternal {
    fn place_building(&mut self, _: i32, _: i32, _: u32) -> bool {
        false
    }
    fn sell_object(&mut self, _: u32) -> bool {
        false
    }
    fn toggle_repair(&mut self, _: u32, _: bool) -> bool {
        false
    }
    fn activate_support(&mut self, _: u32, _: i32, _: i32) -> bool {
        false
    }
    fn update_production(&mut self, _: u8, _: QueueUpdate, _: u32, _: u32) -> bool {
        false
    }
    fn resign(&mut self) -> bool {
        false
    }
    fn drop_player(&mut self, _: u8) -> bool {
        false
    }
    fn ping(&mut self, _: i32, _: i32) {}
    fn set_test_full_map(&mut self, _: bool) {}
    fn debug_command(&mut self, _: u32) {}
    fn race_input(&mut self, _: u32) {}
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ApplySummary {
    pub applied: u32,
    pub rejected: u32,
    pub external: u32,
}

enum ApplyOne {
    Ok,
    Rejected,
    HandledExtern,
}

fn apply_one(action: &PlayerAction, ctx: &mut ApplyCtx<'_>) -> ApplyOne {
    match action {
        PlayerAction::NoAction | PlayerAction::ObserveGame => ApplyOne::Ok,
        PlayerAction::OrderUnits {
            kind,
            focus,
            queued,
            ids,
        } => {
            if ids.is_empty() || !player_owned(ctx.battle, ids) {
                return ApplyOne::Rejected;
            }
            // Stop is never queued.
            let result = if *kind == OrderKind::Stop {
                dispatch_stop(ctx.battle, ids, ctx.width, ctx.height)
            } else {
                dispatch_order(
                    ctx.battle,
                    ids,
                    *kind,
                    *focus,
                    *queued,
                    ctx.width,
                    ctx.height,
                )
            };
            match result {
                OrderResult::Ok { .. } => ApplyOne::Ok,
                OrderResult::Err(_) => ApplyOne::Rejected,
            }
        }
        PlayerAction::ToggleAlliance { to_side, form } => {
            match dispatch_alliance(ctx.battle, ctx.side, *to_side, *form) {
                OrderResult::Ok { .. } => ApplyOne::Ok,
                OrderResult::Err(_) => ApplyOne::Rejected,
            }
        }
        PlayerAction::SelectUnits { ids } => {
            // Selection is session UI state; ApplyCtx consumers read via SessionActions.
            let _ = ids;
            ApplyOne::Ok
        }
        PlayerAction::UpdateQueue {
            queue_type,
            update,
            item_key,
            quantity,
        } => {
            let allowed = admit_queue_update(ctx.production_limits, *update, *quantity);
            let qty = if matches!(*update, QueueUpdate::Add | QueueUpdate::AddNext) {
                allowed
            } else {
                *quantity
            };
            if matches!(*update, QueueUpdate::Add | QueueUpdate::AddNext) && qty == 0 {
                return ApplyOne::Rejected;
            }
            if ctx
                .external
                .update_production(*queue_type, *update, *item_key, qty)
            {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::PlaceBuilding { x, y, type_key } => {
            if ctx.external.place_building(*x, *y, *type_key) {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::SellObject { id } => {
            if ctx.external.sell_object(*id) {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::ToggleRepair { id, enable } => {
            if ctx.external.toggle_repair(*id, *enable) {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::ActivateSuperWeapon { key, x, y } => {
            if ctx.external.activate_support(*key, *x, *y) {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::PingLocation { x, y } => {
            ctx.external.ping(*x, *y);
            ApplyOne::HandledExtern
        }
        PlayerAction::ResignGame => {
            if ctx.external.resign() {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::DropPlayer { side } => {
            if ctx.external.drop_player(*side) {
                ApplyOne::HandledExtern
            } else {
                ApplyOne::Rejected
            }
        }
        PlayerAction::DebugCommand { code } => {
            ctx.external.debug_command(*code);
            ApplyOne::HandledExtern
        }
        PlayerAction::RaceInput { code } => {
            ctx.external.race_input(*code);
            ApplyOne::HandledExtern
        }
        PlayerAction::SetTestFullMap { enable } => {
            ctx.external.set_test_full_map(*enable);
            ApplyOne::HandledExtern
        }
    }
}

/// Build an OrderUnits action from wire payload + current selection.
pub fn order_units_from_payload(
    payload: OrderUnitsPayload,
    selection: &[u32],
) -> Option<PlayerAction> {
    let kind = payload.order_kind()?;
    let mut ids = selection.to_vec();
    if ids.len() > ORDER_UNIT_LIMIT as usize {
        ids.truncate(ORDER_UNIT_LIMIT as usize);
    }
    Some(PlayerAction::OrderUnits {
        kind,
        focus: payload.focus(),
        queued: payload.queued,
        ids,
    })
}

/// Immediate apply helper when the session does not keep a queue.
pub fn apply_order_spec(
    battle: &mut Battle,
    ids: &[u32],
    spec: OrderSpec,
    width: i32,
    height: i32,
) -> OrderResult {
    if spec.kind == OrderKind::Stop {
        return dispatch_stop(battle, ids, width, height);
    }
    dispatch_order(
        battle,
        ids,
        spec.kind,
        spec.focus,
        spec.queued,
        width,
        height,
    )
}

/*
Parent-file call sites still required:

crates/match/src/battle.rs
  - field `actions: actions::SessionActions`
  - handle(): map Request → push_* / orders::dispatch_*
    (forceMove/forceAttack/gather/dock/reload/load/deploy/rally/primary/alliance)
  - ExternalActions for place/sell/support/factory/repair-mode
  - step: dequeue_and_apply; then orders::apply_order_effects (nine hooks)
*/
