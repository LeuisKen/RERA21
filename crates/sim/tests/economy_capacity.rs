use rera21_sim::economy::capacity::Capacity;

#[test]
fn equal_inputs_use_factory_count_for_both_limits() {
    assert_eq!(
        Capacity::for_factories(4, 4),
        Capacity {
            per_kind: 4,
            total: 4,
        }
    );
    assert_eq!(
        Capacity::for_factories(5, 1),
        Capacity {
            per_kind: 5,
            total: 5,
        }
    );
}

#[test]
fn zero_queued_and_max_inputs_preserve_existing_orders() {
    assert_eq!(
        Capacity::for_factories(0, 0),
        Capacity {
            per_kind: 1,
            total: 1,
        }
    );
    assert_eq!(
        Capacity::for_factories(1, 0),
        Capacity {
            per_kind: 1,
            total: 1,
        }
    );
    assert_eq!(
        Capacity::for_factories(u32::MAX, u32::MAX),
        Capacity {
            per_kind: u32::MAX,
            total: u32::MAX,
        }
    );
    assert_eq!(
        Capacity::for_factories(0, u32::MAX),
        Capacity {
            per_kind: 1,
            total: u32::MAX,
        }
    );
}
