use rera21_sim::combat::health::{Health, HealthLevel};

#[test]
fn zero_equal_thresholds_and_clamp() {
    let hp = |current, maximum| Health { current, maximum };
    assert_eq!(hp(0, 100).level(5000, 2500), Some(HealthLevel::Red));
    assert_eq!(hp(50, 100).level(5000, 5000), Some(HealthLevel::Red));
    assert_eq!(hp(51, 100).level(5000, 5000), Some(HealthLevel::Green));
    assert_eq!(hp(u32::MAX, 1).level(1, 0), Some(HealthLevel::Green));
    assert_eq!(hp(0, 1).level(0, 0), Some(HealthLevel::Red));
    // Clamped to full: yellow_bp 10000 is not strictly above, so Yellow.
    assert_eq!(hp(9, 8).level(10_000, 0), Some(HealthLevel::Yellow));
}

#[test]
fn just_above_threshold_without_basis_point() {
    let hp = |current, maximum| Health { current, maximum };
    // 1/3 ≈ 3333.3 bp; yellow 3334 is Green only if rounded up.
    assert_eq!(hp(1, 3).level(3334, 2000), Some(HealthLevel::Yellow));
    assert_eq!(hp(1, 3).level(3333, 2000), Some(HealthLevel::Green));
    // Exactly on yellow stays below Green.
    assert_eq!(hp(1, 2).level(5000, 0), Some(HealthLevel::Yellow));
    assert_eq!(hp(1, 2).level(4999, 0), Some(HealthLevel::Green));
    assert_eq!(hp(1, 4).level(2500, 2500), Some(HealthLevel::Red));
}
