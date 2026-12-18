/// A separate permission for attaching a camera, beyond ordinary world visibility.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq)]
pub struct ObserverAccess {
    pub visible: bool,
    pub alive: bool,
    pub may_observe: bool,
}
