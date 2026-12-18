use rera21_sim::spatial::{Point, SpatialError, SpatialIndex};

fn point(id: u32, x: u16, y: u16) -> Point {
    Point { id, x, y }
}

#[test]
fn row_major_buckets_stable_ties_and_early_exit() {
    let mut grid = SpatialIndex::new(64, 64).unwrap();
    grid.rebuild(&[
        point(4, 32, 32),
        point(2, 32, 31),
        point(9, 31, 31),
        point(3, 31, 32),
        point(1, 31, 31),
        point(7, 0, 0),
    ])
    .unwrap();

    let ids = || grid.within_radius(31, 31, 2).map(|p| p.id);
    assert!(ids().eq([9, 1, 2, 3, 4]));
    assert!(ids().rev().eq([4, 3, 2, 1, 9]));
    let mut visited = 0;
    let found = ids().inspect(|_| visited += 1).find(|&id| id == 1);
    assert_eq!((found, visited), (Some(1), 2));
    assert!(grid.within_radius(31, 31, 0).map(|p| p.id).eq([9, 1]));
    assert_eq!(grid.candidates(31, 31, 0).count(), 3);
}

#[test]
fn invalid_rebuild_keeps_old_index_and_valid_rebuild_replaces_it() {
    assert!(matches!(
        SpatialIndex::new(0, 10),
        Err(SpatialError::EmptyGrid)
    ));
    assert!(matches!(
        SpatialIndex::new(10, 0),
        Err(SpatialError::EmptyGrid)
    ));
    let mut grid = SpatialIndex::new(33, 11).unwrap();
    grid.rebuild(&[point(1, 32, 10)]).unwrap();
    for bad in [point(5, 33, 10), point(5, 32, 11)] {
        assert_eq!(
            grid.rebuild(&[point(2, 4, 6), bad]),
            Err(SpatialError::OutOfBounds { id: 5 })
        );
        assert!(grid.within_radius(35, 14, 5).map(|p| p.id).eq([1]));
    }
    assert_eq!(grid.candidates(u16::MAX, 1, 2).count(), 0);
    assert_eq!(grid.candidates(1, u16::MAX, 2).count(), 0);
    grid.rebuild(&[point(2, 4, 6)]).unwrap();
    assert!(grid.within_radius(0, 0, 8).map(|p| p.id).eq([2]));
    grid.rebuild(&[]).unwrap();
    assert_eq!(grid.candidates(0, 0, u16::MAX).count(), 0);
}

#[test]
fn wide_distances_do_not_wrap() {
    let mut grid = SpatialIndex::new(3, 3).unwrap();
    grid.rebuild(&[point(1, 0, 0), point(2, 0, 1)]).unwrap();
    assert_eq!(grid.within_radius(u16::MAX, u16::MAX, u16::MAX).count(), 0);
    assert!(
        grid.within_radius(u16::MAX, 0, u16::MAX)
            .map(|p| p.id)
            .eq([1])
    );
}

#[test]
fn synthetic_queries_match_the_set_of_points_inside_each_circle() {
    let mut grid = SpatialIndex::new(101, 77).unwrap();
    let points: Vec<_> = (0..1024)
        .map(|id| point(id, (id * 31 % 101) as u16, (id * 17 % 77) as u16))
        .collect();
    grid.rebuild(&points).unwrap();

    for (x, y) in [(0, 0), (31, 64), (32, 63), (100, 76), (160, 31)] {
        for radius in [0, 1, 31, 32, 33, 80, u16::MAX] {
            let expected = points.iter().filter(|p| {
                let dx = i64::from(p.x) - i64::from(x);
                let dy = i64::from(p.y) - i64::from(y);
                dx * dx + dy * dy <= i64::from(radius).pow(2)
            });
            let mut actual: Vec<_> = grid.within_radius(x, y, radius).copied().collect();
            actual.sort_unstable_by_key(|p| p.id);
            assert!(actual.iter().eq(expected), "({x}, {y}) radius={radius}");
        }
    }
}
