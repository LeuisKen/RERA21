use rera21_sim::triggers::elapsed::Elapsed;

#[test]
fn same_frame_repeat_is_stable() {
    let t = Elapsed(7);
    assert!(!t.matches(7));
    assert!(!t.matches(7));
    assert!(t.matches(8));
    assert!(t.matches(8));
}

#[test]
fn zero_and_max_exclusive_bounds() {
    assert!(!Elapsed(0).matches(0));
    assert!(Elapsed(0).matches(1));
    assert!(!Elapsed(u32::MAX).matches(0));
    assert!(!Elapsed(u32::MAX).matches(u32::MAX));
}
