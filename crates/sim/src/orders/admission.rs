//! Capacity gates for production.
//! Remaining-slot math only — no heap allocation on the hot path.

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
