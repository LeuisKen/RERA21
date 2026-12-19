use alloc::vec::Vec;

/// Minimal ownership information for a pending order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Order {
    pub actor: u16,
    pub sequence: u32,
}

impl Order {
    /// Pop the last order only when it belongs to `actor`.
    pub fn undo(queue: &mut Vec<Order>, actor: u16) -> Option<Order> {
        match queue.last() {
            Some(order) if order.actor == actor => queue.pop(),
            _ => None,
        }
    }
}
