//! Parallel observation of a simulation snapshot. The calling thread owns
//! time, command order, conflict resolution, and the simulation RNG.
//! Workers may only read the snapshot and fill their disjoint result slots.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use core::ops::Range;

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
mod native;
#[cfg(all(target_arch = "wasm32", feature = "web-threads"))]
mod web;

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
use native as backend;
#[cfg(all(target_arch = "wasm32", feature = "web-threads"))]
use web as backend;

#[cfg(not(any(
    all(not(target_arch = "wasm32"), feature = "native"),
    all(target_arch = "wasm32", feature = "web-threads")
)))]
mod backend {
    pub(super) fn helpers() -> usize {
        0
    }
    pub(super) fn scope<R>(work: impl FnOnce(&Serial) -> R) -> R {
        work(&Serial)
    }
    pub(super) struct Serial;
    impl Serial {
        pub(super) fn spawn(&self, work: impl FnOnce(&Self) + Send) {
            work(self)
        }
    }
}

// Scheduling changes the partition only. No chunk may rely on its size,
// neighbours or completion order. Keep small workloads on the caller.
const ROSTER_GRAIN: usize = 1024;
const CELL_GRAIN: usize = 16384;
pub const MAX_LANES: usize = 16;

fn lanes(count: usize, grain: usize) -> usize {
    if count < 2 * grain {
        return 1;
    }
    (count / grain).min(backend::helpers() + 1)
}

#[cfg(feature = "diagnostics")]
static TASKS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Only counts tasks that actually ran on helpers, never the calling lane.
#[cfg(feature = "diagnostics")]
pub fn completed_tasks() -> u32 {
    TASKS.load(core::sync::atomic::Ordering::Relaxed)
}

#[inline]
fn completed() {
    #[cfg(feature = "diagnostics")]
    TASKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// Avoid allocating parallel staging buffers when a direct pass is cheaper.
pub fn split_roster(count: usize) -> bool {
    lanes(count, ROSTER_GRAIN) > 1
}

/// Observe two independent views. Caller retains the first (usually larger) job.
pub fn join<A, B: Send>(
    work: usize,
    first: impl FnOnce() -> A,
    second: impl FnOnce() -> B + Send,
) -> (A, B) {
    if !split_roster(work) {
        return (first(), second());
    }
    let mut right = None;
    let left = backend::scope(|scope| {
        scope.spawn(|_| {
            right = Some(second());
            completed();
        });
        first()
    });
    (
        left,
        right.expect("observation completed before scope exit"),
    )
}

/// Feed each contiguous sub-slice to one lane, with its original start index.
fn split<T: Send>(items: &mut [T], parts: usize, visit: impl Fn(usize, &mut [T]) + Sync) {
    if parts == 1 {
        if !items.is_empty() {
            visit(0, items);
        }
        return;
    }
    let width = items.len().div_ceil(parts);
    let (first, tail) = items.split_at_mut(width);
    let visit = &visit;
    backend::scope(|scope| {
        for (i, part) in tail.chunks_mut(width).enumerate() {
            scope.spawn(move |_| {
                visit((i + 1) * width, part);
                completed();
            });
        }
        visit(0, first);
    });
}

/// One reusable output per range, always returned in ascending roster order.
pub fn for_each_chunk<T: Default + Send>(
    count: usize,
    buffers: &mut Vec<T>,
    visit: impl Fn(Range<usize>, &mut T) + Sync,
) {
    if count == 0 {
        buffers.clear();
        return;
    }
    let parts = lanes(count, ROSTER_GRAIN);
    buffers.resize_with(parts, T::default);
    let base = count / parts;
    let extra = count % parts;
    split(buffers, parts, |i, slot| {
        let start = base * i + i.min(extra);
        visit(start..start + base + usize::from(i < extra), &mut slot[0]);
    });
}

/// Project a dense map. Contiguous non-overlapping writes do not require a merge.
pub fn for_each_slice<T: Send>(items: &mut [T], visit: impl Fn(usize, &mut [T]) + Sync) {
    split(items, lanes(items.len(), CELL_GRAIN), visit);
}

#[cfg(test)]
mod tests;
