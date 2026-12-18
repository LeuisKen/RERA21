/// Minimal ownership information for a pending order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Order {
    pub actor: u16,
    pub sequence: u32,
}
