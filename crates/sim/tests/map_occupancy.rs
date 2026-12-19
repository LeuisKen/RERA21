use rera21_sim::map::occupancy::Occupants;

#[test]
fn empty_insert_and_clear_then_reenter() {
    let mut tile = Occupants::default();
    assert_eq!(tile.ids(), &[] as &[u32]);
    assert!(tile.insert(0));
    assert!(tile.insert(u32::MAX));
    assert_eq!(tile.ids(), &[0, u32::MAX]);
    assert!(tile.remove(0));
    assert!(tile.remove(u32::MAX));
    assert_eq!(tile.ids(), &[] as &[u32]);
    assert!(!tile.remove(0));
    assert!(tile.insert(0));
    assert_eq!(tile.ids(), &[0]);
}

#[test]
fn remove_head_and_tail_preserve_middle_order() {
    let mut tile = Occupants::default();
    for id in [3, 5, 8, 2] {
        assert!(tile.insert(id));
    }
    assert!(!tile.insert(5));
    assert_eq!(tile.ids(), &[3, 5, 8, 2]);
    assert!(tile.remove(3));
    assert_eq!(tile.ids(), &[5, 8, 2]);
    assert!(tile.remove(2));
    assert_eq!(tile.ids(), &[5, 8]);
    assert!(!tile.remove(2));
    assert!(tile.insert(2));
    assert_eq!(tile.ids(), &[5, 8, 2]);
    assert!(tile.insert(3));
    assert_eq!(tile.ids(), &[5, 8, 2, 3]);
}
