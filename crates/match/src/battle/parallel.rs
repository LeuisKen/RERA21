//! Read-only work on the same simulation snapshot. Both results are always
//! consumed in input order. No worker owns a clock or a random stream.

#[cfg(not(target_arch = "wasm32"))]
fn helper() -> Option<&'static rayon_core::ThreadPool> {
    use std::sync::OnceLock;
    static POOL: OnceLock<Option<rayon_core::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        if std::thread::available_parallelism().map_or(1, usize::from) < 2
            || std::env::var_os("RERA21_SERIAL_SIM").is_some()
        {
            return None;
        }
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(1)
            .thread_name(|_| "battle-observer".into())
            .build()
            .ok()
    })
    .as_ref()
}

pub(super) fn join<A: Send, B: Send>(
    work: usize,
    first: impl FnOnce() -> A + Send,
    second: impl FnOnce() -> B + Send,
) -> (A, B) {
    // Avoid paying a wakeup on a small roster. Keep the simulation thread
    // busy on the first block, and reuse one helper across matches.
    #[cfg(not(target_arch = "wasm32"))]
    if work >= 2048
        && let Some(pool) = helper()
    {
        let mut right = None;
        let left = pool.in_place_scope(|scope| {
            scope.spawn(|_| right = Some(second()));
            first()
        });
        return (
            left,
            right.expect("observation completed before scope exit"),
        );
    }
    let _ = work;
    (first(), second())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_large_visits_have_the_same_order() {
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
            assert_eq!((result, a, b), ((2, 3), vec![11], vec![12]));
        }
    }
}
