use rera21_sim::world::alliances::{Alliance, Direction};

#[test]
fn every_direction_flag_combination() {
    let formed = |dirs| Alliance {
        formed: true,
        directions: dirs,
    };
    assert!(formed(None).allows(Direction::Forward));
    assert!(formed(None).allows(Direction::Reverse));
    assert!(formed(Some([true, true])).allows(Direction::Forward));
    assert!(formed(Some([true, true])).allows(Direction::Reverse));
    assert!(formed(Some([true, false])).allows(Direction::Forward));
    assert!(!formed(Some([true, false])).allows(Direction::Reverse));
    assert!(!formed(Some([false, true])).allows(Direction::Forward));
    assert!(formed(Some([false, true])).allows(Direction::Reverse));
    assert!(!formed(Some([false, false])).allows(Direction::Forward));
    assert!(!formed(Some([false, false])).allows(Direction::Reverse));
}

#[test]
fn unformed_never_upgrades_one_way() {
    let one_way = Alliance {
        formed: false,
        directions: Some([true, false]),
    };
    assert!(!one_way.allows(Direction::Forward));
    assert!(!one_way.allows(Direction::Reverse));
    assert!(!Alliance::default().allows(Direction::Forward));

    let still_one_way = Alliance {
        formed: true,
        directions: Some([true, false]),
    };
    assert!(still_one_way.allows(Direction::Forward));
    assert!(!still_one_way.allows(Direction::Reverse));
}
