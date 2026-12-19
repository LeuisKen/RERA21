//! Per-actor undo log for pending orders / actions.
//! Tail-only undo: another actor at the tip blocks the previous issuer.

use alloc::vec::Vec;

/// Minimal ownership information for a pending order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Order {
    pub actor: u16,
    pub sequence: u32,
}

impl Order {
    /// Pop the last order only when it belongs to `actor`.
    pub fn undo(queue: &mut Vec<Order>, actor: u16) -> Option<Order> {
        match queue.last() {
            Some(order) if order.actor == actor => queue.pop(),
            _ => None,
        }
    }
}

/// Growing undo log with a monotonic sequence clock.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UndoLog {
    queue: Vec<Order>,
    next_sequence: u32,
}

impl UndoLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn as_slice(&self) -> &[Order] {
        self.queue.as_slice()
    }

    /// Record a new order for `actor`; returns the assigned sequence.
    pub fn push(&mut self, actor: u16) -> u32 {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.queue.push(Order { actor, sequence });
        sequence
    }

    /// Push with an explicit sequence (replay / restore); advances the clock past it.
    pub fn push_at(&mut self, actor: u16, sequence: u32) {
        self.queue.push(Order { actor, sequence });
        if sequence >= self.next_sequence {
            self.next_sequence = sequence.saturating_add(1);
        }
    }

    /// Undo the tip when it belongs to `actor`.
    pub fn undo(&mut self, actor: u16) -> Option<Order> {
        Order::undo(&mut self.queue, actor)
    }

    /// Peek tip without popping.
    pub fn peek(&self) -> Option<Order> {
        self.queue.last().copied()
    }

    /// Drop every entry belonging to `actor` (compact in place).
    pub fn clear_actor(&mut self, actor: u16) {
        self.queue.retain(|o| o.actor != actor);
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }

    /// Reset sequences too (new match).
    pub fn reset(&mut self) {
        self.queue.clear();
        self.next_sequence = 0;
    }
}
