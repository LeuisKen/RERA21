/// Remaining space after accounting for queued and completed items.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub total: u32,
    pub per_kind: u32,
    pub build: Option<u32>,
}
