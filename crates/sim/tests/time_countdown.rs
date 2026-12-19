use rera21_sim::time::countdown::Countdown;

#[test]
fn from_one_expires_once_then_stays_stopped() {
    let mut c = Countdown {
        ticks: 1,
        running: true,
    };
    assert!(!c.advance());
    assert_eq!((c.ticks, c.running), (0, true));
    assert!(c.advance());
    assert!(!c.running);
    assert!(!c.advance());
    assert_eq!((c.ticks, c.running), (0, false));
}

#[test]
fn pause_resume_and_initial_zero() {
    let mut paused = Countdown {
        ticks: 3,
        running: false,
    };
    assert!(!paused.advance());
    assert_eq!((paused.ticks, paused.running), (3, false));

    paused.running = true;
    assert!(!paused.advance());
    assert_eq!((paused.ticks, paused.running), (2, true));

    let mut already_zero = Countdown {
        ticks: 0,
        running: true,
    };
    assert!(already_zero.advance());
    assert!(!already_zero.running);
    assert!(!already_zero.advance());
    assert_eq!(already_zero.ticks, 0);
}
