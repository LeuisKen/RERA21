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
}
