use alloc::vec::Vec;
use core::mem;

/// Pending actions and the last batch handed to the consumer.
#[derive(Debug, Eq, PartialEq)]
pub struct ActionBatch<T> {
    pub pending: Vec<T>,
    pub ready: Vec<T>,
}

impl<T> ActionBatch<T> {
    /// Move the pending queue into ready in order, clearing the previous batch.
    pub fn dequeue_all(&mut self) -> &[T] {
        self.ready.clear();
        mem::swap(&mut self.pending, &mut self.ready);
        &self.ready
    }
}
