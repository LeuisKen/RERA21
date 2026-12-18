/// Search precedence within one mount table. IDs are unique in this slice.
/// The caller resolves names to local IDs before ordering them.
#[derive(Debug)]
pub struct ArchiveOrder<'a> {
    /// Highest precedence first.
    pub mounted: &'a mut [u32],
}
