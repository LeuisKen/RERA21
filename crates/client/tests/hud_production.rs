use rera21_client::hud::production::{CardState, CardStatus, ProductionSlot, QueuePosition};

#[test]
fn empty_queue_and_ready_cards_keep_independent_flags() {
    let empty = ProductionSlot {
        position: QueuePosition::EmptyQueue,
        single_slot: false,
        has_factory: true,
        at_limit: false,
    };
    assert_eq!(
        empty.state(),
        CardState {
            status: CardStatus::Idle,
            disabled: false,
            delivery_blocked: false,
        }
    );
    let ready = ProductionSlot {
        position: QueuePosition::Ready {
            delivery_blocked: false,
        },
        ..empty
    };
    assert_eq!(
        ready.state(),
        CardState {
            status: CardStatus::Ready,
            disabled: false,
            delivery_blocked: false,
        }
    );
    let capped_ready = ProductionSlot {
        at_limit: true,
        position: QueuePosition::Ready {
            delivery_blocked: true,
        },
        ..empty
    };
    assert_eq!(
        capped_ready.state(),
        CardState {
            status: CardStatus::Ready,
            disabled: true,
            delivery_blocked: true,
        }
    );
}

#[test]
fn held_item_without_factory_stays_enabled_with_hold_status() {
    let held = ProductionSlot {
        position: QueuePosition::OnHold,
        single_slot: true,
        has_factory: false,
        at_limit: false,
    };
    assert_eq!(
        held.state(),
        CardState {
            status: CardStatus::OnHold,
            disabled: false,
            delivery_blocked: false,
        }
    );
    let waiting = ProductionSlot {
        position: QueuePosition::Waiting,
        ..held
    };
    assert_eq!(
        waiting.state(),
        CardState {
            status: CardStatus::InQueue,
            disabled: true,
            delivery_blocked: false,
        }
    );
}
