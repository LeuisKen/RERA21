/// A separate permission for attaching a camera, beyond ordinary world visibility.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq)]
pub struct ObserverAccess {
    pub visible: bool,
    pub alive: bool,
    pub may_observe: bool,
}

impl ObserverAccess {
    /// True only when the entity is currently visible, still alive, and explicitly
    /// cleared to host a camera. Shared sight alone never grants attachment.
    pub fn allows(self) -> bool {
        self.visible && self.alive && self.may_observe
    }
}
