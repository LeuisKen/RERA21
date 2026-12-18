//! Run with `cargo bench -p rera21-sim --bench spatial`. The two cases use
//! identical input sizes, one uniform and the other centered on four clusters.
use rera21_sim::spatial::{Point, SpatialIndex};
use std::hint::black_box;
use std::time::{Duration, Instant};

const POINTS: usize = 16_384;
const QUERIES: usize = 2_048;
const RADIUS: u16 = 24;

fn inputs(clustered: bool) -> Vec<Point> {
    let mut seed = 23_818_271_u32;
    let mut coordinate = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        if clustered {
            let center = if seed & 1 == 0 { 250 } else { 750 };
            center - 64 + ((seed >> 1) % 128) as u16
        } else {
            (seed % 1000) as u16
        }
    };
    (0..(POINTS + QUERIES) as u32)
        .map(|id| Point {
            id,
            x: coordinate(),
            y: coordinate(),
        })
        .collect()
}

fn measure(mut batch: impl FnMut()) -> (Duration, Duration) {
    batch(); // Warm up, including the initial allocation for rebuild.
    let mut samples: [Duration; 31] = std::array::from_fn(|_| {
        let start = Instant::now();
        batch();
        start.elapsed()
    });
    samples.sort_unstable();
    (samples[15], samples[29])
}

fn run(name: &str, clustered: bool, budget: usize, expected: (u64, u64)) {
    let data = inputs(clustered);
    let (points, queries) = data.split_at(POINTS);
    let mut index = SpatialIndex::new(1000, 1000).unwrap();
    let (build_p50, build_p95) = measure(|| {
        index.rebuild(black_box(points)).unwrap();
        black_box(&index);
    });
    let candidates: usize = queries
        .iter()
        .map(|q| index.candidates(q.x, q.y, RADIUS).count())
        .sum();
    assert!(
        candidates <= budget,
        "{name} inspected {candidates} candidates, budget {budget}"
    );
    let (query_p50, query_p95) = measure(|| {
        let mut hits = 0;
        let mut digest = 0_u64;
        for q in black_box(queries) {
            for p in index.within_radius(q.x, q.y, RADIUS) {
                hits += 1;
                digest = digest.rotate_left(7) ^ (u64::from(q.id) << 32) ^ u64::from(p.id);
            }
        }
        assert_eq!(black_box((hits, digest)), expected);
    });
    let (hits, digest) = expected;
    println!(
        "{name} points={POINTS} queries={QUERIES} radius={RADIUS} candidates={candidates} \
         hits={hits} digest={digest} build_p50={build_p50:?} build_p95={build_p95:?} \
         query_p50={query_p50:?} query_p95={query_p95:?}"
    );
}

fn main() {
    // Cap the amount of work, not elapsed time on an arbitrary CI host.
    run(
        "uniform",
        false,
        204_385,
        (58_743, 10_064_364_383_292_353_738),
    );
    run(
        "clustered",
        true,
        2_260_536,
        (774_327, 13_271_722_675_553_431_606),
    );
}
