//! Player action / order discriminants and shared queue primitives.
//!
//! Session actions and unit orders use independent numeric spaces. Saved
//! waypoints store the unit order, including the target kind it requires.

pub mod admission;
pub mod batch;
pub mod undo;

/// Unit order stored with a waypoint. Keep these values stable.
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
}

/// Session action codes. Keep 4, 14 and 15 vacant so stale inputs fail decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum ActionKind {
    NoAction = 0,
    DropPlayer = 1,
    ObserveGame = 2,
    ResignGame = 3,
    PlaceBuilding = 5,
    SellObject = 6,
    ToggleRepair = 7,
    SelectUnits = 8,
    OrderUnits = 9,
    UpdateQueue = 10,
    ToggleAlliance = 11,
    ActivateSuperWeapon = 12,
    PingLocation = 13,
}

impl ActionKind {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::NoAction),
            1 => Some(Self::DropPlayer),
            2 => Some(Self::ObserveGame),
            3 => Some(Self::ResignGame),
            5 => Some(Self::PlaceBuilding),
            6 => Some(Self::SellObject),
            7 => Some(Self::ToggleRepair),
            8 => Some(Self::SelectUnits),
            9 => Some(Self::OrderUnits),
            10 => Some(Self::UpdateQueue),
            11 => Some(Self::ToggleAlliance),
            12 => Some(Self::ActivateSuperWeapon),
            13 => Some(Self::PingLocation),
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

#[cfg(test)]
mod tests {
    use super::{ActionKind, OrderKind};

    #[test]
    fn session_codes_keep_their_gaps_without_changing_unit_orders() {
        for raw in 0..=u8::MAX {
            let action = ActionKind::from_u8(raw);
            assert_eq!(action.is_some(), matches!(raw, 0..=3 | 5..=13));
            if let Some(kind) = action {
                assert_eq!(kind as u8, raw);
            }
        }
        assert_eq!(ActionKind::from_u8(5), Some(ActionKind::PlaceBuilding));
        assert_eq!(ActionKind::from_u8(13), Some(ActionKind::PingLocation));
        assert_eq!(OrderKind::from_u8(4), Some(OrderKind::AttackMove));
        assert_eq!(OrderKind::from_u8(14), Some(OrderKind::Gather));
        assert_eq!(OrderKind::from_u8(15), Some(OrderKind::Repair));
    }
}
