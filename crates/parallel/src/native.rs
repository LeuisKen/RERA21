extern crate std;
use rayon_core::{Scope, ThreadPool, ThreadPoolBuilder};
use std::sync::OnceLock;

fn pool() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        if std::env::var_os("RERA21_SERIAL_SIM").is_some() {
            return None;
        }
        let threads = std::env::var("RERA21_SIM_THREADS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map_or(1, usize::from)
                    .min(4)
            })
            .clamp(1, super::MAX_LANES);
        if threads == 1 {
            return None;
        }
        let builder = ThreadPoolBuilder::new()
            .num_threads(threads - 1)
            .thread_name(|i| std::format!("battle-observer-{i}"));
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        builder.build().ok()
    })
    .as_ref()
}

pub(super) fn helpers() -> usize {
    pool().map_or(0, ThreadPool::current_num_threads)
}

pub(super) fn scope<'a, R>(work: impl FnOnce(&Scope<'a>) -> R) -> R {
    pool().expect("active simulation pool").in_place_scope(work)
}
