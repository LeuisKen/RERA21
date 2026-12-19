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
