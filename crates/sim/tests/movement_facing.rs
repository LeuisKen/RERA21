use rera21_sim::movement::facing::Facing;

#[test]
fn equal_limit_moves_strict_less_snaps() {
    // Distance exactly equal to the limit is not a snap; report the signed step.
    assert_eq!(Facing(10).toward(Facing(20), 10), (Facing(20), 10));
    assert_eq!(Facing(20).toward(Facing(10), 10), (Facing(10), -10));

    // Distance strictly below the limit snaps and reports zero.
    assert_eq!(Facing(10).toward(Facing(20), 11), (Facing(20), 0));
    assert_eq!(Facing(20).toward(Facing(10), 11), (Facing(10), 0));
}

#[test]
fn zero_limit_full_turn_and_wrap() {
    // Already aligned: stay put with a zero report even when the limit is zero.
    assert_eq!(Facing(45).toward(Facing(45), 0), (Facing(45), 0));
    assert_eq!(Facing(405).toward(Facing(45), 0), (Facing(45), 0));

    // Non-zero arc with a zero limit cannot move.
    assert_eq!(Facing(90).toward(Facing(180), 0), (Facing(90), 0));

    // Limits larger than one full turn always snap when there is any arc left.
    assert_eq!(Facing(10).toward(Facing(200), 400), (Facing(200), 0));
    assert_eq!(Facing(720).toward(Facing(181), 361), (Facing(181), 0));

    // Crossing zero in both directions.
    assert_eq!(Facing(358).toward(Facing(2), 5), (Facing(2), 0));
    assert_eq!(Facing(2).toward(Facing(358), 1), (Facing(1), -1));
    assert_eq!(Facing(2).toward(Facing(358), 4), (Facing(358), -4));
    // Distance 4 strictly below limit 5 snaps and reports zero.
    assert_eq!(Facing(2).toward(Facing(358), 5), (Facing(358), 0));

    // Half-turn tie prefers the positive direction.
    assert_eq!(Facing(90).toward(Facing(270), 5), (Facing(95), 5));
}
