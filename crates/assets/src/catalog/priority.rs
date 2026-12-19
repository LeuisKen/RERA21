/// Search precedence within one mount table. IDs are unique in this slice.
/// The caller resolves names to local IDs before ordering them.
#[derive(Debug)]
pub struct ArchiveOrder<'a> {
    /// Highest precedence first.
    pub mounted: &'a mut [u32],
}

impl ArchiveOrder<'_> {
    /// Move mounted IDs from `priority` to the front in that order.
    /// Unmounted or repeated policy IDs are skipped. Other mounts keep relative order.
    /// Returns the number of distinct mounted IDs that matched.
    pub fn promote(&mut self, priority: &[u32]) -> usize {
        let mut hits = 0;
        let mut dest = 0;
        for &id in priority {
            let Some(offset) = self.mounted[dest..]
                .iter()
                .position(|&mounted| mounted == id)
            else {
                continue;
            };
            let index = dest + offset;
            if index != dest {
                let value = self.mounted[index];
                self.mounted.copy_within(dest..index, dest + 1);
                self.mounted[dest] = value;
            }
            dest += 1;
            hits += 1;
        }
        hits
    }
}
