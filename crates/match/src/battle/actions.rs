//! Player action decode / queue / apply for the battle session.

use rera21_sim::battle::Battle;
use rera21_sim::orders::admission::{Limits, QueueUpdate, admit_queue_update};
use rera21_sim::orders::batch::ActorQueue;
use rera21_sim::orders::{ActionKind, OrderFocus, OrderKind, OrderSpec};

use super::orders::{OrderResult, dispatch_alliance, dispatch_order};

/// An action waiting for the next simulation step.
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
}

impl PlayerAction {
    pub fn kind(&self) -> ActionKind {
        match self {
            Self::NoAction => ActionKind::NoAction,
            Self::DropPlayer { .. } => ActionKind::DropPlayer,
            Self::ObserveGame => ActionKind::ObserveGame,
            Self::ResignGame => ActionKind::ResignGame,
            Self::PlaceBuilding { .. } => ActionKind::PlaceBuilding,
            Self::SellObject { .. } => ActionKind::SellObject,
            Self::ToggleRepair { .. } => ActionKind::ToggleRepair,
            Self::SelectUnits { .. } => ActionKind::SelectUnits,
            Self::OrderUnits { .. } => ActionKind::OrderUnits,
            Self::UpdateQueue { .. } => ActionKind::UpdateQueue,
            Self::ToggleAlliance { .. } => ActionKind::ToggleAlliance,
            Self::ActivateSuperWeapon { .. } => ActionKind::ActivateSuperWeapon,
            Self::PingLocation { .. } => ActionKind::PingLocation,
        }
    }
}

/// Actions of the session that wait for the next step.
pub struct SessionActions {
    queue: ActorQueue<PlayerAction>,
    /// Issuing side for alliance / ownership (default player 0).
    side: u8,
}

impl SessionActions {
    pub fn new(side: u8) -> Self {
        Self {
            queue: ActorQueue::new(u16::from(side)),
            side,
        }
    }

    pub fn push(&mut self, action: PlayerAction) -> bool {
        self.queue.push_for(u16::from(self.side), action);
        true
    }

    pub fn pending_len(&self) -> usize {
        self.queue.pending_len()
    }

    /// Drain and apply every pending action through `ctx`.
    pub fn dequeue_and_apply(&mut self, ctx: &mut ApplyCtx<'_>) -> ApplySummary {
        let mut summary = ApplySummary::default();
        for entry in self.queue.dequeue_attributed() {
            match apply_one(&entry.action, ctx) {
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
            // Stop is never queued.
            let spec = if *kind == OrderKind::Stop {
                OrderSpec::immediate(OrderKind::Stop, OrderFocus::None)
            } else {
                OrderSpec {
                    kind: *kind,
                    focus: *focus,
                    queued: *queued,
                }
            };
            let result = dispatch_order(ctx.battle, ids, spec, ctx.width, ctx.height);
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
        // The client keeps the selection.
        PlayerAction::SelectUnits { .. } => ApplyOne::Ok,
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_orders_still_load_but_are_not_session_opcodes() {
        use crate::battle::{PlannedOrder, Request};
        use serde_json::json;

        for (code, command) in [
            (4, json!({"op":"attackMove","ids":[1],"x":2,"y":3})),
            (14, json!({"op":"gather","ids":[1],"x":2,"y":3})),
            (15, json!({"op":"engineerRepair","id":1,"target":2})),
        ] {
            let request: Request = serde_json::from_value(command).unwrap();
            let order = PlannedOrder::from_request(request).unwrap();
            let saved = serde_json::to_value(&order).unwrap();
            assert_eq!(saved[1]["Order"], code);
            assert_eq!(ActionKind::from_u8(code), None);
            assert!(serde_json::from_value::<Request>(json!({"op":code})).is_err());
            assert_eq!(
                serde_json::from_value::<PlannedOrder>(saved).unwrap(),
                order
            );
        }
    }

    #[test]
    fn large_selection_survives_pending_actions() {
        let order = PlayerAction::OrderUnits {
            kind: OrderKind::Move,
            focus: OrderFocus::Cell { x: 7, y: 8 },
            queued: false,
            ids: (1..=512).rev().collect(),
        };
        let mut actions = SessionActions::new(0);
        for _ in 0..300 {
            assert!(actions.push(order.clone()));
        }
        assert_eq!(actions.pending_len(), 300);
        let pending = actions.queue.dequeue_attributed();
        assert_eq!(pending.len(), 300);
        assert!(pending.iter().all(|entry| entry.action == order));
    }
}
