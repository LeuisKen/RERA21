// The host initializes the global pool in a dedicated simulation worker
// before exposing the battle API. The browser UI thread never waits here.
pub(super) fn helpers() -> usize {
    rayon_core::current_num_threads().min(super::MAX_LANES - 1)
}

pub(super) fn scope<'a, R>(work: impl FnOnce(&rayon_core::Scope<'a>) -> R) -> R {
    rayon_core::in_place_scope(work)
}
