use rera21_render_api::view::observer::ObserverAccess;

#[test]
fn every_flag_combination_is_explicit() {
    let cases = [
        (true, true, true, true),
        (true, true, false, false),
        (true, false, true, false),
        (true, false, false, false),
        (false, true, true, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, false),
    ];
    for (visible, alive, may_observe, expected) in cases {
        let access = ObserverAccess {
            visible,
            alive,
            may_observe,
        };
        assert_eq!(
            access.allows(),
            expected,
            "visible={visible} alive={alive} may_observe={may_observe}"
        );
    }
}

#[test]
fn shared_sight_without_observe_flag_stays_denied() {
    let sight_only = ObserverAccess {
        visible: true,
        alive: true,
        may_observe: false,
    };
    assert!(!sight_only.allows());
    assert!(
        !ObserverAccess {
            visible: false,
            alive: false,
            may_observe: false,
        }
        .allows()
    );
}
