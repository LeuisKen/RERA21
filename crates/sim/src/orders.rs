//! Player action / order discriminants and shared queue primitives.
//!
//! Numeric order matches baseline `OrderType` / `ActionType`. Payloads and
//! admission live in submodules; battle execution lives in `battle::orders`.

pub mod admission;
pub mod batch;
pub mod undo;

/// Hard cap on units processed by one OrderUnits action (baseline `ORDER_UNIT_LIMIT`).
pub const ORDER_UNIT_LIMIT: u32 = 128;
/// Wait ticks inserted between a queued order and the next (baseline WaitTicks 5).
pub const QUEUE_GAP_TICKS: u32 = 5;
/// Soft cap on pending orders per living unit (contiguous ring).
pub const MAX_QUEUED_PER_UNIT: u32 = 16;

/// Baseline `OrderType` discriminant. Stable numeric order — do not renumber.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum OrderKind {
    Move = 0,
    ForceMove = 1,
    Attack = 2,
    ForceAttack = 3,
    AttackMove = 4,
    Guard = 5,
    GuardArea = 6,
    Capture = 7,
    Occupy = 8,
    Deploy = 9,
    DeploySelected = 10,
    Stop = 11,
    Cheer = 12,
    Dock = 13,
    Gather = 14,
    Repair = 15,
    Scatter = 16,
    EnterTransport = 17,
    PlaceBomb = 18,
    RepeatCapture = 19,
}

impl OrderKind {
    /// Parse a raw discriminant; unknown values yield `None`.
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Move),
            1 => Some(Self::ForceMove),
            2 => Some(Self::Attack),
            3 => Some(Self::ForceAttack),
            4 => Some(Self::AttackMove),
            5 => Some(Self::Guard),
            6 => Some(Self::GuardArea),
            7 => Some(Self::Capture),
            8 => Some(Self::Occupy),
            9 => Some(Self::Deploy),
            10 => Some(Self::DeploySelected),
            11 => Some(Self::Stop),
            12 => Some(Self::Cheer),
            13 => Some(Self::Dock),
            14 => Some(Self::Gather),
            15 => Some(Self::Repair),
            16 => Some(Self::Scatter),
            17 => Some(Self::EnterTransport),
            18 => Some(Self::PlaceBomb),
            19 => Some(Self::RepeatCapture),
            _ => None,
        }
    }

    /// Whether the order may omit a map / object focus.
    pub fn target_optional(self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::Cheer
                | Self::Scatter
                | Self::Guard
                | Self::Deploy
                | Self::DeploySelected
        )
    }

    /// Whether the order ends a waypoint chain (terminal feedback).
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Guard
                | Self::GuardArea
                | Self::Capture
                | Self::Occupy
                | Self::Deploy
                | Self::DeploySelected
                | Self::Stop
                | Self::EnterTransport
                | Self::Repair
        )
    }

    /// Fallback priority walk when the clicked order is invalid for a unit.
    /// Mirrors baseline `orderPriorities` (RepeatCapture is present but skipped
    /// by [`crate::battle::resolve_order_kind`]).
    pub fn fallback_priority() -> &'static [Self] {
        &[
            Self::Occupy,
            Self::Dock,
            Self::Attack,
            Self::Capture,
            Self::RepeatCapture,
            Self::Repair,
            Self::EnterTransport,
            Self::PlaceBomb,
            Self::Deploy,
            Self::Gather,
        ]
    }
}

/// Baseline `ActionType` discriminant. Stable numeric order — do not renumber.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum ActionKind {
    NoAction = 0,
    DropPlayer = 1,
    ObserveGame = 2,
    ResignGame = 3,
    DebugCommand = 4,
    PlaceBuilding = 5,
    SellObject = 6,
    ToggleRepair = 7,
    SelectUnits = 8,
    OrderUnits = 9,
    UpdateQueue = 10,
    ToggleAlliance = 11,
    ActivateSuperWeapon = 12,
    PingLocation = 13,
    RaceInput = 14,
    SetTestFullMap = 15,
}

impl ActionKind {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::NoAction),
            1 => Some(Self::DropPlayer),
            2 => Some(Self::ObserveGame),
            3 => Some(Self::ResignGame),
            4 => Some(Self::DebugCommand),
            5 => Some(Self::PlaceBuilding),
            6 => Some(Self::SellObject),
            7 => Some(Self::ToggleRepair),
            8 => Some(Self::SelectUnits),
            9 => Some(Self::OrderUnits),
            10 => Some(Self::UpdateQueue),
            11 => Some(Self::ToggleAlliance),
            12 => Some(Self::ActivateSuperWeapon),
            13 => Some(Self::PingLocation),
            14 => Some(Self::RaceInput),
            15 => Some(Self::SetTestFullMap),
            _ => None,
        }
    }
}

/// Map / object focus for an order. Cells use map coordinates; `unit` is an object id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderFocus {
    /// No tile or object (Stop / Cheer / Guard / Scatter / DeploySelected).
    None,
    /// Ground or minimap cell.
    Cell { x: i32, y: i32 },
    /// Object only (rare; prefer [`Self::CellUnit`] when a tile is known).
    Unit { id: u32 },
    /// Object plus its anchor / click cell.
    CellUnit { x: i32, y: i32, id: u32 },
}

impl OrderFocus {
    pub fn cell(self) -> Option<(i32, i32)> {
        match self {
            Self::Cell { x, y } | Self::CellUnit { x, y, .. } => Some((x, y)),
            Self::None | Self::Unit { .. } => None,
        }
    }

    pub fn unit(self) -> Option<u32> {
        match self {
            Self::Unit { id } | Self::CellUnit { id, .. } => Some(id),
            Self::None | Self::Cell { .. } => None,
        }
    }

    pub fn is_none(self) -> bool {
        matches!(self, Self::None)
    }
}

/// One validated unit order ready for queue / interrupt / execute.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderSpec {
    pub kind: OrderKind,
    pub focus: OrderFocus,
    /// When true, append behind current work; otherwise replace (interrupt).
    pub queued: bool,
}

impl OrderSpec {
    pub fn immediate(kind: OrderKind, focus: OrderFocus) -> Self {
        Self {
            kind,
            focus,
            queued: false,
        }
    }

    pub fn queued(kind: OrderKind, focus: OrderFocus) -> Self {
        Self {
            kind,
            focus,
            queued: true,
        }
    }
}
