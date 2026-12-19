//! Capacity gates for production and unit-order batches.
//! Remaining-slot math only — no heap allocation on the hot path.

use super::{MAX_QUEUED_PER_UNIT, ORDER_UNIT_LIMIT, OrderKind};

/// Remaining space after accounting for queued and completed items.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub total: u32,
    pub per_kind: u32,
    pub build: Option<u32>,
}

impl Limits {
    /// Cap `requested` by every present remaining-slot limit.
    pub fn admit(self, requested: u32) -> u32 {
        let mut allowed = requested.min(self.total).min(self.per_kind);
        if let Some(build) = self.build {
            allowed = allowed.min(build);
        }
        allowed
    }
}

/// Unit-order batch caps (OrderUnits + per-unit queue depth).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderCaps {
    /// Max units accepted from one OrderUnits action.
    pub batch_units: u32,
    /// Max pending orders stored per living unit (including the active head).
    pub per_unit: u32,
    /// Global pending-order soft cap across all units (0 = unlimited).
    pub global_pending: u32,
}

impl Default for OrderCaps {
    fn default() -> Self {
        Self {
            batch_units: ORDER_UNIT_LIMIT,
            per_unit: MAX_QUEUED_PER_UNIT,
            global_pending: 0,
        }
    }
}

impl OrderCaps {
    /// How many of `requested` unit slots this batch may keep.
    pub fn admit_batch(self, requested: u32) -> u32 {
        requested.min(self.batch_units)
    }

    /// How many additional orders a unit may enqueue given current depth.
    pub fn admit_queue(self, current_depth: u32, requested: u32) -> u32 {
        let room = self.per_unit.saturating_sub(current_depth);
        requested.min(room)
    }

    /// Global pending room when a soft cap is configured.
    pub fn admit_global(self, used: u32, requested: u32) -> u32 {
        if self.global_pending == 0 {
            return requested;
        }
        let room = self.global_pending.saturating_sub(used);
        requested.min(room)
    }
}

/// Live occupancy counters for order admission (filled by the battle bank).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OrderOccupancy {
    pub pending_total: u32,
    pub unit_depth: u32,
}

impl OrderOccupancy {
    /// Combined remaining slots for one new order on this unit.
    pub fn remaining(self, caps: OrderCaps) -> u32 {
        let per = caps.per_unit.saturating_sub(self.unit_depth);
        if caps.global_pending == 0 {
            return per;
        }
        let global = caps.global_pending.saturating_sub(self.pending_total);
        per.min(global)
    }

    /// Whether one more order of `kind` may enter under `caps`.
    pub fn may_accept(self, caps: OrderCaps, kind: OrderKind) -> bool {
        let _ = kind;
        self.remaining(caps) > 0
    }
}

/// Production-queue update kind (baseline `UpdateType`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum QueueUpdate {
    Add = 0,
    Cancel = 1,
    Pause = 2,
    Resume = 3,
    AddNext = 4,
}

impl QueueUpdate {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Add),
            1 => Some(Self::Cancel),
            2 => Some(Self::Pause),
            3 => Some(Self::Resume),
            4 => Some(Self::AddNext),
            _ => None,
        }
    }

    /// How many new production slots this update would consume (0 for cancel/pause/resume).
    pub fn requested_slots(self, quantity: u32) -> u32 {
        match self {
            Self::Add | Self::AddNext => quantity,
            Self::Cancel | Self::Pause | Self::Resume => 0,
        }
    }
}

/// Admit a production update against remaining queue capacity.
pub fn admit_queue_update(
    limits: Limits,
    update: QueueUpdate,
    quantity: u32,
) -> u32 {
    let want = update.requested_slots(quantity);
    if want == 0 {
        return 0;
    }
    limits.admit(want)
}
