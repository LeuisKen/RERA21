use rera21_sim::map::projection::ScreenDelta;

#[test]
fn positive_axes_and_zero_delta() {
    assert_eq!(ScreenDelta { x: 0, y: 0 }.to_world(), (0, 0));
    assert_eq!(ScreenDelta { x: 0, y: 1 }.to_world(), (8, 8));
    assert_eq!(ScreenDelta { x: -1, y: 0 }.to_world(), (-5, 4));
    assert_eq!(ScreenDelta { x: 60, y: 0 }.to_world(), (256, -256));
}

#[test]
fn both_axes_negative_and_i32_min_widen() {
    assert_eq!(ScreenDelta { x: -30, y: -15 }.to_world(), (-256, 0));
    assert_eq!(ScreenDelta { x: -1, y: -1 }.to_world(), (-13, -5));
    let (x, y) = ScreenDelta {
        x: i32::MIN,
        y: i32::MIN,
    }
    .to_world();
    assert!(x < y && x < i64::from(i32::MIN));
    assert_eq!(
        ScreenDelta { x: i32::MIN, y: 0 }.to_world(),
        (
            (i64::from(i32::MIN) * 256).div_euclid(60),
            (-i64::from(i32::MIN) * 256).div_euclid(60)
        )
    );
}
