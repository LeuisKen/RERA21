use super::*;
use crate::config::Setup;

fn coop() -> Room {
    let mut r = Room {
        local: 0,
        capacity: SOLO_MAX_SEATS,
        players: vec![Player {
            row: 0,
            name: "Host".into(),
            ready: true,
        }],
        map: rera21_profiles::seats::RandomMap::new(SOLO_MAX_SEATS, 23).name(),
        setup: Setup {
            lan_humans: 1,
            ..Setup::default()
        },
        speed: 4,
        address: String::new(),
    };
    r.setup.populate_generated(r.capacity);
    r.coop();
    r
}

#[test]
fn human_limit_does_not_limit_the_total_roster() {
    let mut r = coop();
    for i in 1..ONLINE_INITIAL_SEATS {
        assert_eq!(r.join(format!("guest {i}")), Some(i));
        assert!(r.cooperative() && r.verify("ra2") && r.verify("yuri"));
    }
    assert_eq!(r.join("extra".into()), None);
    assert_eq!(
        r.setup.rows.iter().filter(|s| s.cpu > 0).count(),
        SOLO_MAX_SEATS - ONLINE_INITIAL_SEATS
    );
    let mut link = Link {
        host: true,
        ..Default::default()
    };
    link.view.room = Some(r);
    link.peers.insert(6, 3);
    link.drop_peer(6, String::new()).unwrap();
    let r = link.view.room.as_mut().unwrap();
    assert!(r.verify("ra2") && r.cooperative());
    assert_eq!(r.join("replacement".into()), Some(3));
    assert!(r.verify("ra2") && r.cooperative());
    r.players.swap(0, 1);
    assert!(!r.verify("ra2"));
    r.players.swap(0, 1);
    r.setup.lan_humans |= 1 << ONLINE_INITIAL_SEATS;
    assert!(!r.verify("ra2"));
}

#[test]
fn room_revision_binds_ready_state_to_one_seat_and_setup() {
    let mut r = coop();
    r.local = r.join("guest".into()).unwrap();
    let mut guest = Link {
        profile: "ra2".into(),
        ..Default::default()
    };
    guest
        .guest_control(Msg::Snapshot(Box::new(r.clone()), 2))
        .unwrap();
    assert!(guest.guest_control(Msg::Begin(2, 0)).is_err());
    r.players[1].ready = true;
    r.local = r.join("other".into()).unwrap();
    assert!(
        guest
            .guest_control(Msg::Snapshot(Box::new(r.clone()), 3))
            .is_err()
    );
    r.local = 1;
    r.players[2].ready = true;
    guest.guest_control(Msg::Snapshot(Box::new(r), 4)).unwrap();
    assert!(guest.guest_control(Msg::Begin(2, 0)).is_err());
    guest.guest_control(Msg::Begin(4, 0)).unwrap();
    assert!(guest.guest_control(Msg::Go).is_err());
    guest.record_load(1, [1; 32], 5).unwrap();
    assert!(guest.record_load(2, [2; 32], 5).is_err());
    assert!(guest.record_load(2, [1; 32], 6).is_err());
}

#[test]
fn checkpoints_block_until_receipt_and_refuse_divergence() {
    let mut h = Link {
        host: true,
        phase: Phase::Playing,
        done: turn::CHECK,
        stamp: 77,
        ..Default::default()
    };
    h.peers.insert(9, 1);
    h.receipts[1] = turn::CHECK - 1;
    assert!(h.turn().unwrap().is_none());
    let receipt = |stamp: u64| {
        let mut b = vec![turn::RECEIPT];
        b.extend(turn::CHECK.to_le_bytes());
        b.extend(stamp.to_le_bytes());
        b
    };
    assert!(h.incoming(9, &receipt(78)).is_err());
    assert!(h.turn().unwrap().is_none());
    h.incoming(9, &receipt(77)).unwrap();
    assert!(h.incoming(9, &receipt(77)).is_err());
    assert_eq!(h.receipts[1], turn::CHECK);
}

#[test]
fn disconnect_during_send_is_committed_in_next_turn() {
    let mut room = coop();
    room.join("guest".into());
    let mut h = Link {
        host: true,
        phase: Phase::Playing,
        io: Some(Transport::host(0, "").unwrap()),
        ..Default::default()
    };
    h.view.room = Some(room);
    h.peers.insert(9, 1);
    assert!(h.turn().unwrap().unwrap().is_empty());
    h.finish(0).unwrap();
    assert!(matches!(
        &h.turn().unwrap().unwrap()[..],
        [(1, Input::Drop)]
    ));
    h.finish(0).unwrap();
    assert!(h.turn().unwrap().unwrap().is_empty());
}
