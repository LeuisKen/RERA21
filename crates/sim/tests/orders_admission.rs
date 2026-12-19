use rera21_sim::orders::admission::Limits;

#[test]
fn each_limit_can_be_the_binding_cap() {
    let base = Limits {
        total: 9,
        per_kind: 7,
        build: Some(5),
    };
    assert_eq!(Limits { total: 2, ..base }.admit(9), 2);
    assert_eq!(
        Limits {
            per_kind: 3,
            ..base
        }
        .admit(9),
        3
    );
    assert_eq!(
        Limits {
            build: Some(4),
            ..base
        }
        .admit(9),
        4
    );
    assert_eq!(base.admit(1), 1);
}

#[test]
fn zero_and_max_requested_are_honored() {
    let open = Limits {
        total: u32::MAX,
        per_kind: u32::MAX,
        build: None,
    };
    assert_eq!(open.admit(0), 0);
    assert_eq!(open.admit(u32::MAX), u32::MAX);
    assert_eq!(
        Limits {
            build: Some(u32::MAX),
            ..open
        }
        .admit(u32::MAX),
        u32::MAX
    );
    assert_eq!(
        Limits {
            total: 0,
            per_kind: u32::MAX,
            build: None,
        }
        .admit(5),
        0
    );
}
