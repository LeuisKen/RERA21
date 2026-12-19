#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capacity {
    pub per_kind: u32,
    pub total: u32,
}

impl Capacity {
    /// Derive queue capacity from factory count and existing orders.
    ///
    /// Per-kind capacity is at least one, otherwise equal to the factory count.
    /// Total capacity is the larger of the queued order count and per-kind
    /// capacity. Existing orders are never truncated here.
    pub fn for_factories(factories: u32, queued: u32) -> Self {
        let per_kind = if factories == 0 { 1 } else { factories };
        let total = if queued > per_kind { queued } else { per_kind };
        Capacity { per_kind, total }
    }
}
