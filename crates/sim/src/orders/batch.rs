use alloc::vec::Vec;

/// Pending actions and the last batch handed to the consumer.
#[derive(Debug, Eq, PartialEq)]
pub struct ActionBatch<T> {
    pub pending: Vec<T>,
    pub ready: Vec<T>,
}
