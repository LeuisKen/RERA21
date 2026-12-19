use rera21_sim::time::activity::Activity;

#[test]
fn start_bound_still_active_at_equal_elapsed_then_expires() {
    let mut a = Activity {
        start: Some(10),
        duration: 3,
        remaining: 3,
    };
    assert!(!a.advance(13));
    assert_eq!(
        a,
        Activity {
            start: Some(10),
            duration: 3,
            remaining: 2,
        }
    );
    assert!(a.advance(14));
    assert_eq!(a, Activity::default());
    assert!(!a.advance(14));
}

#[test]
fn missing_start_early_now_and_last_remaining() {
    let mut idle = Activity {
        start: Some(1),
        duration: 9,
        remaining: 0,
    };
    assert!(!idle.advance(u32::MAX));
    assert_eq!(
        idle,
        Activity {
            start: Some(1),
            duration: 9,
            remaining: 0,
        }
    );

    let mut no_start = Activity {
        start: None,
        duration: 8,
        remaining: 2,
    };
    assert!(!no_start.advance(0));
    assert_eq!(no_start.remaining, 1);
    assert_eq!(no_start.start, None);
    assert!(no_start.advance(0));
    assert_eq!(no_start, Activity::default());

    let mut before_start = Activity {
        start: Some(40),
        duration: 5,
        remaining: 2,
    };
    assert!(!before_start.advance(10));
    assert_eq!(before_start.remaining, 1);
    assert_eq!(before_start.start, Some(40));

    let mut last = Activity {
        start: Some(0),
        duration: 100,
        remaining: 1,
    };
    assert!(last.advance(1));
    assert_eq!(last, Activity::default());
}
