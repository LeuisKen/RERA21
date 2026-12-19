use alloc::vec::Vec;

/// Unique entity IDs in entry order for one occupied tile.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Occupants(Vec<u32>);

impl Occupants {
    /// Insert `id` if absent. Returns `true` only when membership changes.
    /// Duplicate insert leaves order unchanged.
    pub fn insert(&mut self, id: u32) -> bool {
        if self.0.contains(&id) {
            return false;
        }
        self.0.push(id);
        true
    }

    /// Remove `id` if present. Returns `true` only when membership changes.
    /// Remaining IDs keep their relative order (no `swap_remove`).
    pub fn remove(&mut self, id: u32) -> bool {
        let Some(index) = self.0.iter().position(|&existing| existing == id) else {
            return false;
        };
        self.0.remove(index);
        true
    }

    /// Borrow the current occupants in entry order.
    pub fn ids(&self) -> &[u32] {
        &self.0
    }
}
