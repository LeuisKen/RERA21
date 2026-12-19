//! Contiguous pending / ready action batches and attributed actor queues.
//! Reuses buffers across dequeue cycles — no hot-path allocation beyond growth.

use alloc::vec::Vec;
use core::mem;

/// Pending actions and the last batch handed to the consumer.
#[derive(Debug, Eq, PartialEq)]
pub struct ActionBatch<T> {
    pub pending: Vec<T>,
    pub ready: Vec<T>,
}

impl<T> Default for ActionBatch<T> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            ready: Vec::new(),
        }
    }
}

impl<T> ActionBatch<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move the pending queue into ready in order, clearing the previous batch.
    pub fn dequeue_all(&mut self) -> &[T] {
        self.ready.clear();
        mem::swap(&mut self.pending, &mut self.ready);
        &self.ready
    }

    pub fn push(&mut self, item: T) {
        self.pending.push(item);
    }

    /// Push when under `cap`; returns false without mutating when full.
    pub fn push_limited(&mut self, item: T, cap: usize) -> bool {
        if self.pending.len() >= cap {
            return false;
        }
        self.pending.push(item);
        true
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.ready.clear();
    }

    /// Drop the last pending item when present.
    pub fn pop_last(&mut self) -> Option<T> {
        self.pending.pop()
    }

    /// Peek the last pending item.
    pub fn last(&self) -> Option<&T> {
        self.pending.last()
    }
}

/// Action tagged with the issuing actor (house / seat number).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Attributed<T> {
    pub actor: u16,
    pub action: T,
}

/// Local skirmish-style queue: push attributed actions, undo only own tail.
#[derive(Debug)]
pub struct ActorQueue<T> {
    batch: ActionBatch<Attributed<T>>,
    /// Default actor for unscoped push / undo.
    actor: u16,
}

impl<T> ActorQueue<T> {
    pub fn new(actor: u16) -> Self {
        Self {
            batch: ActionBatch::new(),
            actor,
        }
    }

    pub fn set_actor(&mut self, actor: u16) {
        self.actor = actor;
    }

    pub fn actor(&self) -> u16 {
        self.actor
    }

    pub fn push(&mut self, action: T) {
        self.push_for(self.actor, action);
    }

    pub fn push_for(&mut self, actor: u16, action: T) {
        self.batch.push(Attributed { actor, action });
    }

    pub fn push_for_limited(&mut self, actor: u16, action: T, cap: usize) -> bool {
        self.batch
            .push_limited(Attributed { actor, action }, cap)
    }

    /// Last action only when it belongs to `actor` (default: current actor).
    pub fn get_last(&self, actor: Option<u16>) -> Option<&T> {
        let want = actor.unwrap_or(self.actor);
        match self.batch.last() {
            Some(entry) if entry.actor == want => Some(&entry.action),
            _ => None,
        }
    }

    /// Pop last only when it belongs to `actor`.
    pub fn dequeue_last(&mut self, actor: Option<u16>) -> Option<T> {
        let want = actor.unwrap_or(self.actor);
        match self.batch.last() {
            Some(entry) if entry.actor == want => self.batch.pop_last().map(|e| e.action),
            _ => None,
        }
    }

    /// Drain all pending into ready; returns attributed slice for the consumer.
    pub fn dequeue_attributed(&mut self) -> &[Attributed<T>] {
        self.batch.dequeue_all()
    }

    pub fn clear(&mut self) {
        self.batch.clear();
    }

    pub fn pending_len(&self) -> usize {
        self.batch.pending_len()
    }
}
