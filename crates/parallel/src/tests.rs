//! Deterministic boundary tests for the shared schedulers.
//! Lane count may vary by backend; only coverage and reuse are asserted.

use alloc::vec;
use alloc::vec::Vec;

use super::{for_each_chunk, for_each_slice, join};

fn record_chunk_ranges(count: usize, buffers: &mut Vec<(usize, usize)>) {
    for_each_chunk(count, buffers, |range, slot| {
        *slot = (range.start, range.end);
    });
}

fn assert_exact_cover(count: usize, ranges: &[(usize, usize)]) {
    let mut cursor = 0;
    for &(start, end) in ranges {
        assert_eq!(start, cursor, "chunks must be contiguous and ascending");
        assert!(start < end, "each block must have work");
        cursor = end;
    }
    assert_eq!(cursor, count);
}

fn paint_slice(items: &mut [u32]) {
    for_each_slice(items, |start, part| {
        for (offset, slot) in part.iter_mut().enumerate() {
            assert_eq!(*slot, u32::MAX);
            *slot = u32::try_from(start + offset).expect("slice index fits u32");
        }
    });
}

fn assert_slice_identity(items: &[u32]) {
    for (i, value) in items.iter().enumerate() {
        assert_eq!(*value, u32::try_from(i).expect("slice index fits u32"));
    }
}

#[test]
fn for_each_chunk_empty_clears_and_skips_visit() {
    let mut buffers = vec![(1, 2), (3, 4)];
    for_each_chunk(0, &mut buffers, |_, _| {
        panic!("empty roster must not visit a chunk");
    });
    assert!(buffers.is_empty());
}

#[test]
fn for_each_slice_empty_skips_visit() {
    let mut items = Vec::<u32>::new();
    for_each_slice(&mut items, |_, _| {
        panic!("empty slice must not visit a part");
    });
    assert!(items.is_empty());
}

#[test]
fn chunk_partitions_cover_the_roster_across_resizes() {
    let mut buffers = vec![(99, 100), (101, 102)];
    for count in [
        1, 2047, 2048, 2049, 4095, 4096, 5001, 8192, 16384, 7, 0, 3072,
    ] {
        record_chunk_ranges(count, &mut buffers);
        assert_exact_cover(count, &buffers);
    }
}

#[test]
fn slice_parts_cover_reused_storage_exactly_once() {
    let mut items = Vec::new();
    for len in [1, 16383, 16384, 16385, 32768, 40001, 65537, 3, 0, 100000] {
        items.resize(len, u32::MAX);
        items.fill(u32::MAX);
        paint_slice(&mut items);
        assert_slice_identity(&items);
    }
}
#[test]
fn join_returns_values_in_argument_order() {
    for count in [1, 2047, 2048, 65536] {
        let mut a = Vec::new();
        let mut b = Vec::new();
        let result = join(
            count,
            || {
                a.push(11);
                2
            },
            || {
                b.push(12);
                3
            },
        );
        assert_eq!((result, a, b), ((2, 3), alloc::vec![11], alloc::vec![12]));
    }
}
