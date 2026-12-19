use alloc::vec::Vec;

/// Scratch nodes live only for a single search.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SearchNode {
    pub cell: u32,
    pub parent: Option<u32>,
    pub closed: bool,
    pub cost: Option<u32>,
    pub score: Option<u32>,
    pub heap_index: Option<u32>,
}

#[derive(Debug, Default)]
pub struct SearchScratch(Vec<SearchNode>);

impl SearchScratch {
    pub fn nodes(&self) -> &[SearchNode] {
        &self.0
    }

    pub fn capacity(&self) -> usize {
        self.0.capacity()
    }

    /// Append a default node that only sets `cell`, returning a mutable borrow.
    pub fn push(&mut self, cell: u32) -> &mut SearchNode {
        self.0.push(SearchNode {
            cell,
            ..Default::default()
        });
        let index = self.0.len() - 1;
        &mut self.0[index]
    }

    /// Drop logical length while keeping allocated capacity for reuse.
    pub fn reset(&mut self) {
        self.0.clear();
    }
}
