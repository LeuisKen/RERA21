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

impl ProductionSlot {
    /// Display status, disable flags, and delivery block for one production card.
    pub fn state(self) -> CardState {
        let status = match self.position {
            QueuePosition::EmptyQueue | QueuePosition::AbsentFromBusyQueue => CardStatus::Idle,
            QueuePosition::Waiting => CardStatus::InQueue,
            QueuePosition::Producing => CardStatus::Started,
            QueuePosition::OnHold => CardStatus::OnHold,
            QueuePosition::Ready { .. } => CardStatus::Ready,
        };
        let delivery_blocked = match self.position {
            QueuePosition::Ready { delivery_blocked } => delivery_blocked,
            _ => false,
        };
        let at_head = matches!(
            self.position,
            QueuePosition::Producing | QueuePosition::OnHold | QueuePosition::Ready { .. }
        );
        let queue_busy = !matches!(self.position, QueuePosition::EmptyQueue);
        let disabled = self.at_limit
            || (!self.has_factory && !at_head)
            || (self.single_slot && queue_busy && !at_head);
        CardState {
            status,
            disabled,
            delivery_blocked,
        }
    }
}
