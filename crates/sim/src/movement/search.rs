//! Reusable A* search scratch (baseline `PathFinder` / `SearchStatePool`).
//! Continuous node storage; `reset` drops length and keeps capacity.
//! Best-effort returns the closest reached node when the open set empties.

use alloc::vec::Vec;
use core::cmp::Ordering;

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

    pub fn nodes_mut(&mut self) -> &mut [SearchNode] {
        &mut self.0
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

    /// Ensure at least `n` default nodes exist (extends with empty cells).
    pub fn ensure(&mut self, n: usize) {
        if self.0.len() < n {
            self.0.resize(n, SearchNode::default());
        }
    }
}

/// Min-(f, g, cell) via max-heap reverse ordering for stable ties.
#[derive(Clone, Debug, Eq, PartialEq)]
struct HeapEntry {
    f: u32,
    g: u32,
    /// Index into [`SearchScratch`] node list.
    node: u32,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .cmp(&self.f)
            .then_with(|| other.g.cmp(&self.g))
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Reusable open heap + node pool for one graph search.
#[derive(Debug, Default)]
pub struct PathSearch {
    nodes: SearchScratch,
    heap: Vec<HeapEntry>,
    /// Dense cell → node index+1 (0 = unseen). Sized by caller via [`PathSearch::begin`].
    seen: Vec<u32>,
    /// Reused neighbour expand buffer (avoids per-expand alloc).
    neigh: Vec<u32>,
}

/// Outcome of [`PathSearch::find`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathResult {
    /// Exact goal reached; `end` is the goal node index in the scratch.
    Found { end: u32 },
    /// Open set exhausted; `end` is the closest (lowest remaining h) node when
    /// best-effort was requested and progress was made.
    BestEffort { end: u32 },
    /// No path (strict) or no improving node (best-effort).
    None,
}

impl PathSearch {
    pub fn scratch(&self) -> &SearchScratch {
        &self.nodes
    }

    /// Start a new search; clears nodes/heap and ensures `seen` covers `cells`.
    pub fn begin(&mut self, cells: usize) {
        self.nodes.reset();
        self.heap.clear();
        if self.seen.len() < cells {
            self.seen.resize(cells, 0);
        } else {
            for v in &mut self.seen[..cells] {
                *v = 0;
            }
        }
    }

    /// A* over an 8-neighbour (or fewer) expand callback.
    /// `heuristic(cell)` / `edge(from,to)` are costs; `admit` rejects nodes.
    /// `expand` writes neighbour cell ids into the provided buffer (cleared by caller).
    pub fn find(
        &mut self,
        cells: usize,
        start: u32,
        goal: u32,
        best_effort: bool,
        max_expanded: u32,
        mut admit: impl FnMut(u32) -> bool,
        mut heuristic: impl FnMut(u32) -> u32,
        mut edge: impl FnMut(u32, u32) -> u32,
        mut expand: impl FnMut(u32, &mut Vec<u32>),
    ) -> PathResult {
        if start == goal {
            return PathResult::None;
        }
        if (start as usize) >= cells || (goal as usize) >= cells {
            return PathResult::None;
        }
        self.begin(cells);
        if !admit(goal) && !best_effort {
            return PathResult::None;
        }

        let start_i = self.nodes.0.len() as u32;
        {
            let n = self.nodes.push(start);
            n.cost = Some(0);
            n.score = Some(heuristic(start));
            n.parent = None;
            n.closed = false;
        }
        self.seen[start as usize] = start_i.saturating_add(1);
        self.heap_push(HeapEntry {
            f: self.nodes.0[start_i as usize].score.unwrap_or(0),
            g: 0,
            node: start_i,
        });

        let mut best = start_i;
        let mut best_h = heuristic(start);
        let mut expanded = 0u32;

        while let Some(HeapEntry { g, node, .. }) = self.heap_pop() {
            let cur = node as usize;
            if self.nodes.0[cur].closed {
                continue;
            }
            if self.nodes.0[cur].cost != Some(g) {
                continue;
            }
            self.nodes.0[cur].closed = true;
            let cell = self.nodes.0[cur].cell;
            if cell == goal {
                return PathResult::Found { end: node };
            }
            expanded = expanded.saturating_add(1);
            if expanded > max_expanded {
                break;
            }

            self.neigh.clear();
            expand(cell, &mut self.neigh);
            let neigh_len = self.neigh.len();
            for i in 0..neigh_len {
                let next_cell = self.neigh[i];
                if (next_cell as usize) >= cells {
                    continue;
                }
                if !admit(next_cell) {
                    continue;
                }
                let step = edge(cell, next_cell);
                let Some(ng) = g.checked_add(step) else {
                    continue;
                };
                let seen = self.seen[next_cell as usize];
                let ni = if seen == 0 {
                    let idx = self.nodes.0.len() as u32;
                    let n = self.nodes.push(next_cell);
                    n.cost = Some(u32::MAX);
                    n.score = None;
                    n.parent = None;
                    n.closed = false;
                    self.seen[next_cell as usize] = idx.saturating_add(1);
                    idx as usize
                } else {
                    (seen as usize).saturating_sub(1)
                };
                if self.nodes.0[ni].closed {
                    continue;
                }
                if self.nodes.0[ni]
                    .cost
                    .is_some_and(|c| ng >= c && c != u32::MAX)
                {
                    continue;
                }
                let h = heuristic(next_cell);
                self.nodes.0[ni].parent = Some(node);
                self.nodes.0[ni].cost = Some(ng);
                self.nodes.0[ni].score = Some(ng.saturating_add(h));
                if h < best_h {
                    best_h = h;
                    best = ni as u32;
                }
                self.heap_push(HeapEntry {
                    f: ng.saturating_add(h),
                    g: ng,
                    node: ni as u32,
                });
            }
        }

        if best_effort && best != start_i {
            PathResult::BestEffort { end: best }
        } else {
            PathResult::None
        }
    }

    /// Walk parents from `end` back to start; fills `out` as start→…→end cell ids.
    pub fn reconstruct(&self, end: u32, out: &mut Vec<u32>) {
        out.clear();
        let mut cur = Some(end);
        while let Some(i) = cur {
            let node = match self.nodes.0.get(i as usize) {
                Some(n) => n,
                None => break,
            };
            out.push(node.cell);
            cur = node.parent;
        }
        out.reverse();
    }

    /// First step after `start` toward `end`, or `None`.
    pub fn first_step(&self, start: u32, end: u32) -> Option<u32> {
        let mut path = Vec::new();
        self.reconstruct(end, &mut path);
        if path.len() < 2 || path[0] != start {
            return None;
        }
        Some(path[1])
    }

    fn heap_push(&mut self, entry: HeapEntry) {
        self.heap.push(entry);
        let mut i = self.heap.len() - 1;
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.heap[i] <= self.heap[parent] {
                break;
            }
            self.heap.swap(i, parent);
            i = parent;
        }
        if let Some(e) = self.heap.get(i) {
            if let Some(n) = self.nodes.0.get_mut(e.node as usize) {
                n.heap_index = Some(i as u32);
            }
        }
    }

    fn heap_pop(&mut self) -> Option<HeapEntry> {
        let len = self.heap.len();
        if len == 0 {
            return None;
        }
        let out = self.heap.swap_remove(0);
        if !self.heap.is_empty() {
            self.sift_down(0);
        }
        Some(out)
    }

    fn sift_down(&mut self, mut i: usize) {
        let len = self.heap.len();
        loop {
            let left = i * 2 + 1;
            let right = left + 1;
            let mut best = i;
            if left < len && self.heap[left] > self.heap[best] {
                best = left;
            }
            if right < len && self.heap[right] > self.heap[best] {
                best = right;
            }
            if best == i {
                break;
            }
            self.heap.swap(i, best);
            i = best;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn push_defaults_and_mutable_fill() {
        let mut scratch = SearchScratch::default();
        assert!(scratch.nodes().is_empty());

        let first = scratch.push(3);
        assert_eq!(
            *first,
            SearchNode {
                cell: 3,
                ..Default::default()
            }
        );
        first.parent = Some(0);
        first.cost = Some(5);
        first.closed = true;

        scratch.push(4).score = Some(9);
        assert_eq!(
            scratch.nodes(),
            &[
                SearchNode {
                    cell: 3,
                    parent: Some(0),
                    closed: true,
                    cost: Some(5),
                    score: None,
                    heap_index: None,
                },
                SearchNode {
                    cell: 4,
                    score: Some(9),
                    ..Default::default()
                },
            ]
        );
    }

    #[test]
    fn reuse_clears_parent_cost_keeps_capacity() {
        let mut scratch = SearchScratch::default();
        for cell in 0..16 {
            let node = scratch.push(cell);
            node.parent = Some(cell.saturating_sub(1));
            node.cost = Some(cell * 2);
            node.score = Some(cell * 3);
            node.closed = true;
            node.heap_index = Some(cell);
        }
        let capacity = scratch.capacity();
        assert!(capacity >= 16);

        scratch.reset();
        assert!(scratch.nodes().is_empty());
        assert_eq!(scratch.capacity(), capacity);

        scratch.push(100);
        scratch.push(200).parent = Some(0);
        assert_eq!(
            scratch.nodes(),
            &[
                SearchNode {
                    cell: 100,
                    ..Default::default()
                },
                SearchNode {
                    cell: 200,
                    parent: Some(0),
                    ..Default::default()
                },
            ]
        );
    }

    #[test]
    fn path_search_finds_and_best_effort_near_wall() {
        // 1×5 corridor: cells 0-1-2-3-4 with 2 blocked.
        let blocked = [false, false, true, false, false];
        let mut search = PathSearch::default();
        let result = search.find(
            5,
            0,
            4,
            true,
            64,
            |c| !blocked[c as usize],
            |c| (4u32.saturating_sub(c)) * 1000,
            |_a, _b| 1000,
            |c, out| {
                if c > 0 {
                    out.push(c - 1);
                }
                if c + 1 < 5 {
                    out.push(c + 1);
                }
            },
        );
        match result {
            PathResult::BestEffort { end } => {
                let step = search.first_step(0, end);
                assert_eq!(step, Some(1));
            }
            other => panic!("expected best effort, got {other:?}"),
        }

        let strict = search.find(
            5,
            0,
            4,
            false,
            64,
            |c| !blocked[c as usize],
            |c| (4u32.saturating_sub(c)) * 1000,
            |_a, _b| 1000,
            |c, out| {
                if c > 0 {
                    out.push(c - 1);
                }
                if c + 1 < 5 {
                    out.push(c + 1);
                }
            },
        );
        assert_eq!(strict, PathResult::None);

        // Open corridor: exact find.
        let open = [false; 5];
        let found = search.find(
            5,
            0,
            4,
            false,
            64,
            |c| !open[c as usize],
            |c| (4u32.saturating_sub(c)) * 1000,
            |_a, _b| 1000,
            |c, out| {
                if c > 0 {
                    out.push(c - 1);
                }
                if c + 1 < 5 {
                    out.push(c + 1);
                }
            },
        );
        assert!(matches!(found, PathResult::Found { .. }));
        if let PathResult::Found { end } = found {
            let mut path = vec![];
            search.reconstruct(end, &mut path);
            assert_eq!(path, &[0, 1, 2, 3, 4]);
        }
    }
}
