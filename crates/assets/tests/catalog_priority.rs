use rera21_assets::catalog::priority::ArchiveOrder;

#[test]
fn empty_mount_table_counts_nothing() {
    let mut order = ArchiveOrder { mounted: &mut [] };
    assert_eq!(order.promote(&[1, 2, 1]), 0);
    assert_eq!(order.mounted, &[] as &[u32]);
    assert_eq!(order.promote(&[]), 0);
}

#[test]
fn already_leading_ids_still_count_and_reversals_reorder() {
    let mut order = ArchiveOrder {
        mounted: &mut [4, 5, 6],
    };
    assert_eq!(order.promote(&[4]), 1);
    assert_eq!(order.mounted, &[4, 5, 6]);
    assert_eq!(order.promote(&[6, 5, 4]), 3);
    assert_eq!(order.mounted, &[6, 5, 4]);
    assert_eq!(order.promote(&[6, 5, 4]), 3);
    assert_eq!(order.mounted, &[6, 5, 4]);
}

#[test]
fn misses_leave_existing_order_alone() {
    let mut order = ArchiveOrder {
        mounted: &mut [10, 11],
    };
    assert_eq!(order.promote(&[99, 100]), 0);
    assert_eq!(order.mounted, &[10, 11]);
}
