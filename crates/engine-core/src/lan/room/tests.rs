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
fn telemetry_requires_whole_records_before_updating_the_monitor() {
    let mut guest = Link::default();
    guest.view.room = Some(coop());
    guest.migration.members = 1;
    guest.reset_meters();
    let report = [2, 0, 42, 0, 1, 10, 0, 0, 0, 20, 0, 0, 0];
    for end in 2..report.len() {
        assert!(guest.read_report(&report[..end]).is_err());
    }
    let mut extra = report.to_vec();
    extra.push(0);
    assert!(guest.read_report(&extra).is_err());
    assert_eq!(guest.meters.display.rows[0].rtt_ms, 0);
    guest.read_report(&report).unwrap();
    let row = &guest.meters.display.rows[0];
    assert_eq!(
        (row.rtt_ms, row.lag, row.tx_bps, row.rx_bps),
        (42, 1, 10, 20)
    );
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
    assert!(guest.guest_control(Msg::Go(BTreeMap::new())).is_err());
    guest.record_load(1, [1; 32], 5).unwrap();
    assert!(guest.record_load(2, [2; 32], 5).is_err());
    assert!(guest.record_load(2, [1; 32], 6).is_err());
}

#[test]
fn progress_uses_authenticated_rows_and_cannot_release_a_turn() {
    let mut r = coop();
    let guest_row = r.join("guest".into()).unwrap();
    let mut host = Link {
        host: true,
        ..Default::default()
    };
    host.view.room = Some(r.clone());
    host.peers.insert(7, guest_row);
    assert!(host.host_control(7, Msg::LoadProgress(30)).is_err());
    host.begin(123);
    assert!(host.host_control(9, Msg::LoadProgress(30)).is_err());
    assert!(host.host_control(7, Msg::LoadProgress(100)).is_err());
    host.report_progress(60).unwrap();
    host.host_control(7, Msg::LoadProgress(45)).unwrap();
    assert!(std::mem::take(&mut host.report_pending));
    host.host_control(7, Msg::LoadProgress(45)).unwrap();
    host.host_control(7, Msg::LoadProgress(30)).unwrap();
    assert!(!host.report_pending);
    assert_eq!(&host.load_progress()[..2], &[60, 45]);
    assert!(host.loaded.is_empty() && !host.playing());

    r.local = guest_row;
    let mut guest = Link::default();
    guest.view.room = Some(r);
    guest.begin(123);
    guest.stage(guest_row, 95).unwrap();
    guest.guest_control(Msg::LoadReport(host.progress)).unwrap();
    assert_eq!(&guest.load_progress()[..2], &[60, 95]);
    let mut spoof = host.progress;
    spoof[2] = 99;
    assert!(guest.guest_control(Msg::LoadReport(spoof)).is_err());
    spoof[2] = 0;
    spoof[0] = 101;
    assert!(guest.guest_control(Msg::LoadReport(spoof)).is_err());
    guest.record_load(guest_row, [1; 32], 7).unwrap();
    guest.guest_control(Msg::LoadReport(host.progress)).unwrap();
    assert_eq!(&guest.load_progress()[..2], &[60, 100]);
    assert!(!guest.playing());
    assert!(guest.drop_peer(HOST, "gone".into()).is_err());
    assert!(host.drop_peer(7, "gone".into()).is_err());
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

// A real socket takeover with different delivered prefixes. Row 2 has received
// its own first order, row 1 (the successor) and row 3 have not. No peer has
// received the second one. Both orders must execute precisely once.
#[test]
fn partial_fanout_recovers_to_longest_history_and_requeues_only_unsealed_orders() {
    let mut r = coop();
    let mut survivors = Vec::new();
    let mut roster = Migration::default();
    for row in 1..=3 {
        assert_eq!(r.join(format!("P{row}")), Some(row));
        let mut g = Link {
            phase: Phase::Playing,
            ..Link::default()
        };
        let c = g.migration.listen().unwrap();
        roster
            .insert(row, c, SocketAddr::from(([127, 0, 0, 1], 1)))
            .unwrap();
        survivors.push(g);
    }
    for (i, g) in survivors.iter_mut().enumerate() {
        let mut room = r.clone();
        room.local = i + 1;
        g.migration.members = room.setup.lan_humans;
        g.migration
            .accept_roster(roster.roster(), room.setup.lan_humans, room.local)
            .unwrap();
        g.view.room = Some(room);
        g.reset_meters();
    }
    let mut p = Pending::default();
    let first = Input::Cheer.pack().unwrap();
    p.push(2, first.clone()).unwrap();
    let mut log = [Vec::new(), Vec::new(), Vec::new()];
    survivors[1].outbox.sent(first);
    survivors[1].outbox.sent(Input::Resign.pack().unwrap());
    // Include an entire window of lost turns. No participant may keep sealing
    // while any survivor still needs the old coordinator's history.
    for tick in 0..turn::WINDOW {
        survivors[1].accept_turn(p.seal(tick)).unwrap();
    }
    for g in &mut survivors {
        g.transfer(false).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    while !log.iter().all(|r| r.len() >= 3) {
        for (g, record) in survivors.iter_mut().zip(&mut log) {
            g.poll().unwrap();
            if g.needs_stamp() {
                g.recovered(g.done.into()).unwrap();
            }
            if let Some(t) = g.turn().unwrap() {
                for (row, input) in t {
                    record.push((
                        row,
                        match input {
                            Input::Cheer => 0,
                            Input::Resign => 1,
                            Input::Drop => 2,
                            _ => unreachable!(),
                        },
                    ));
                }
                g.finish(0).unwrap();
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    for events in log {
        assert_eq!(events, [(2, 0), (0, 2), (2, 1)]);
    }
}

#[test]
fn old_host_cannot_seal_a_smaller_electorate_after_a_liveness_failure() {
    let mut link = Link {
        host: true,
        phase: Phase::Playing,
        ..Default::default()
    };
    link.migration.members = 0b11;
    link.pending.drop_seat(1);
    assert!(link.turn().is_err());
    assert_eq!(link.migration.members, 0b11);
    link.migration.members = 0b1111;
    link.peers.insert(8, 1);
    assert!(link.require_majority().is_err());
    link.migration.members = 0b111;
    assert!(link.require_majority().is_ok());
}

fn until(deadline: Instant, mut ready: impl FnMut() -> bool) {
    while !ready() {
        assert!(Instant::now() < deadline, "LAN transfer stalled");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn playing_group(size: usize) -> Vec<Link> {
    let mut room = coop();
    for i in 1..size {
        room.join(format!("Player {i}")).unwrap();
    }
    let mut host = Transport::host(0, "test").unwrap();
    let mut group: Vec<_> = (0..size)
        .map(|local| {
            let mut link = Link {
                phase: Phase::Loading,
                host: local == 0,
                ..Default::default()
            };
            room.local = local;
            link.view.room = Some(room.clone());
            link
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    for seat in 1..size {
        let addr = SocketAddr::from(([127, 0, 0, 1], host.port()));
        let mut io = Transport::join(addr, "test").unwrap();
        let mut connected = false;
        until(deadline, || {
            for e in host.poll() {
                if let Event::Connected(id) = e {
                    group[0].peers.insert(id, seat);
                }
            }
            connected |= io
                .poll()
                .iter()
                .any(|e| matches!(e, Event::Connected(HOST)));
            connected && group[0].peers.len() == seat
        });
        group[seat].io = Some(io);
        group[seat].upstream = Some(addr);
    }
    group[0].io = Some(host);
    for g in &mut group {
        g.loaded([1; 32], 19).unwrap()
    }
    until(deadline, || {
        for g in &mut group {
            g.poll().unwrap()
        }
        group.iter().all(Link::playing)
    });
    group
}
#[test]
fn coordinator_rotation_preserves_members_and_budgets_and_checks_every_stamp() {
    let mut group = playing_group(3);
    for old in 0..3 {
        let owner = (old + 1) % 3;
        group[old].handoff().unwrap();
        assert!(group[old].turn().unwrap().is_none());
        group[old].submit(&Input::Cheer).unwrap();
        until(Instant::now() + Duration::from_secs(10), || {
            for g in &mut group {
                g.poll().unwrap();
                if g.needs_stamp() {
                    g.recovered(91).unwrap()
                }
            }
            group.iter().all(|g| {
                g.monitor()
                    .is_some_and(|m| !m.migrating && m.host == owner && m.rows.len() == 3)
            })
        });
        let checkpoint = group[0].done;
        let mut heard = [0; 3];
        until(Instant::now() + Duration::from_secs(10), || {
            for g in &mut group {
                g.poll().unwrap();
                if g.done < checkpoint + 32
                    && let Some(turn) = g.turn().unwrap()
                {
                    for (row, input) in turn {
                        assert!(matches!(input, Input::Cheer));
                        assert_eq!(row, old);
                        heard[g.local()] += 1;
                    }
                    g.finish(91).unwrap();
                }
            }
            group.iter().all(|g| g.done == checkpoint + 32)
        });
        assert_eq!(heard, [1, 1, 1]);
    }
    group[0].handoff().unwrap();
    until(Instant::now() + Duration::from_secs(10), || {
        for g in &mut group {
            let result = g.poll().and_then(|()| {
                if g.needs_stamp() {
                    g.recovered(g.local() as u64)
                } else {
                    Ok(())
                }
            });
            if let Err(e) = result {
                assert!(e.contains("Inconsistent recovered battle"), "{e}");
                return true;
            }
        }
        false
    });
}
#[test]
fn two_players_only_the_designated_successor_can_continue_on_loss() {
    let mut group = playing_group(2);
    let mut guest = group.pop().unwrap();
    drop(group);
    until(Instant::now() + Duration::from_secs(10), || {
        guest.poll().unwrap();
        if guest.needs_stamp() {
            guest.recovered(19).unwrap()
        }
        guest.host && !guest.migration.active()
    });
    assert!(matches!(
        guest.turn().unwrap().unwrap()[..],
        [(0, Input::Drop)]
    ));
    guest.finish(0).unwrap();
    assert!(guest.turn().unwrap().unwrap().is_empty());
}
