use rera21_trace::{Difference, Frame, compare};

fn frame(tick: u32) -> Frame {
    Frame {
        tick,
        state: 11,
        events: 12,
    }
}

#[test]
fn wire_format_is_fixed_width_little_endian() {
    let sample = Frame {
        tick: 0x03020100,
        state: 0x0b0a090807060504,
        events: 0xff1211100f0e0d0c,
    };
    let bytes = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 255,
    ];
    assert_eq!(sample.to_bytes(), bytes);
    assert_eq!(Frame::from_bytes(bytes), sample);
}

#[test]
fn a_quiet_tick_is_valid_but_empty_evidence_is_not() {
    assert_eq!(compare(&[], &[]), Err(Difference::Empty));
    let frames = [frame(0), frame(1)];
    assert_eq!(compare(&frames, &frames), Ok(()));
}

#[test]
fn reports_the_first_difference_even_if_state_later_converges() {
    let reference = [frame(0), frame(1), frame(2)];
    for changed in [
        Frame {
            events: 0,
            ..frame(1)
        },
        Frame {
            state: 0,
            ..frame(1)
        },
    ] {
        assert_eq!(
            compare(&reference, &[frame(0), changed, frame(2)]),
            Err(Difference::At {
                index: 1,
                reference: Some(frame(1)),
                candidate: Some(changed)
            })
        );
    }
}

#[test]
fn flags_shared_gaps_and_duplicate_ticks() {
    for bad in [frame(0), frame(2)] {
        let frames = [frame(0), bad];
        assert!(matches!(
            compare(&frames, &frames),
            Err(Difference::At { index: 1, .. })
        ));
    }
}

#[test]
fn flags_truncation_on_either_side() {
    let full = [frame(0), frame(1)];
    for (left, right) in [(&full[..], &full[..1]), (&full[..1], &full[..])] {
        assert_eq!(
            compare(left, right),
            Err(Difference::At {
                index: 1,
                reference: left.get(1).copied(),
                candidate: right.get(1).copied()
            })
        );
    }
}
