use rera21_sim::world::vision::{VisionLink, VisionParty};

#[test]
fn passive_one_way_and_unallied_reject() {
    let a = VisionParty {
        id: 3,
        ..Default::default()
    };
    let b = VisionParty {
        id: 4,
        ..Default::default()
    };
    let mutual = VisionLink {
        allied: [true, true],
        shares_vision: false,
    };
    assert!(!mutual.allows(VisionParty { passive: true, ..a }, b));
    assert!(
        !VisionLink {
            allied: [false, true],
            shares_vision: true,
        }
        .allows(a, b)
    );
    assert!(!VisionLink::default().allows(a, b));
}

#[test]
fn party_swap_and_scenario_share_priority() {
    let a = VisionParty {
        id: 7,
        ..Default::default()
    };
    let b = VisionParty {
        id: 8,
        ..Default::default()
    };
    let forward_only = VisionLink {
        allied: [true, false],
        shares_vision: false,
    };
    assert!(!forward_only.allows(a, b));
    assert!(!forward_only.allows(b, a));

    let house = VisionParty {
        scenario_house: true,
        scenario_control: false,
        ..a
    };
    let peer = VisionParty {
        scenario_control: true,
        ..b
    };
    let linked = VisionLink {
        allied: [true, true],
        shares_vision: false,
    };
    assert!(!linked.allows(house, peer));
    assert!(
        VisionLink {
            shares_vision: true,
            ..linked
        }
        .allows(house, peer)
    );
    assert!(linked.allows(
        VisionParty {
            scenario_control: true,
            ..house
        },
        peer
    ));
}
