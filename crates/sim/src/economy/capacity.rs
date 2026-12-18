#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capacity {
    pub per_kind: u32,
    pub total: u32,
}
