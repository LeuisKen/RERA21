use rera21_sim::map::footprint::Rect;

#[test]
fn interior_clip_is_column_major_and_lazy() {
    let r = Rect {
        x: 0,
        y: 1,
        width: 2,
        height: 2,
    };
    assert!(r.cells(4, 4).eq([(0, 1), (0, 2), (1, 1), (1, 2)]));
    let mut iter = r.cells(4, 4);
    assert_eq!(iter.next(), Some((0, 1)));
    assert!(iter.take(2).eq([(0, 2), (1, 1)]));
}

#[test]
fn negative_zero_area_and_fully_outside() {
    let base = Rect {
        x: -2,
        y: -1,
        width: 4,
        height: 3,
    };
    // [-2, 2) × [-1, 2) clipped to [0, 2) × [0, 2)
    assert!(base.cells(10, 10).eq([(0, 0), (0, 1), (1, 0), (1, 1)]));
    assert_eq!(Rect { width: 0, ..base }.cells(10, 10).next(), None);
    assert_eq!(Rect { height: 0, ..base }.cells(10, 10).next(), None);
    assert_eq!(
        Rect {
            x: 50,
            y: 50,
            width: 3,
            height: 3,
        }
        .cells(8, 8)
        .next(),
        None
    );
    assert_eq!(
        Rect {
            x: i32::MIN,
            y: i32::MIN,
            width: u16::MAX,
            height: u16::MAX,
        }
        .cells(2, 2)
        .count(),
        0
    );
    assert_eq!(
        Rect {
            x: -1,
            y: 0,
            width: 1,
            height: 1,
        }
        .cells(0, 0)
        .next(),
        None
    );
}
