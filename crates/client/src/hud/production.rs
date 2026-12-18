/// The caller groups queue entries by item. Only the first match determines the state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueuePosition {
    EmptyQueue,
    AbsentFromBusyQueue,
    Waiting,
    Producing,
    OnHold,
    Ready { delivery_blocked: bool },
}

/// Availability and limits are resolved for this item by the simulation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProductionSlot {
    pub position: QueuePosition,
    pub single_slot: bool,
    pub has_factory: bool,
    pub at_limit: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardStatus {
    Idle,
    InQueue,
    Started,
    OnHold,
    Ready,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CardState {
    pub status: CardStatus,
    pub disabled: bool,
    pub delivery_blocked: bool,
}
