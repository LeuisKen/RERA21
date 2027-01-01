mod traffic;

use super::*;
use std::{
    collections::BTreeMap,
    thread,
    time::{Duration, Instant},
};

fn wait(mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "LAN loopback timeout"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

fn join(host: &mut Transport, addr: IpAddr, password: &str) -> (Transport, PeerId) {
    let mut client = Transport::join(SocketAddr::new(addr, host.port()), password).unwrap();
    let mut joined = false;
    let mut peer = None;
    wait(|| {
        for event in host.poll() {
            match event {
                Event::Connected(id) => peer = Some(id),
                other => panic!("unexpected host event {other:?}"),
            }
        }
        for event in client.poll() {
            match event {
                Event::Connected(HOST) => joined = true,
                other => panic!("unexpected client event {other:?}"),
            }
        }
        joined && peer.is_some()
    });
    (client, peer.unwrap())
}

#[test]
fn direct_addresses_use_numeric_ipv4_ipv6_and_explicit_ports() {
    for (input, output) in [
        (" 192.168.1.4 ", "192.168.1.4:32121"),
        ("127.0.0.1:1256", "127.0.0.1:1256"),
        ("::1", "[::1]:32121"),
        ("[::1]", "[::1]:32121"),
        ("[2001:db8::1]:5000", "[2001:db8::1]:5000"),
        ("fe80::a%3", "[fe80::a%3]:32121"),
    ] {
        assert_eq!(parse_address(input).unwrap().to_string(), output);
    }
    for bad in [
        "",
        "0.0.0.0",
        "::",
        "ff02::1",
        "127.0.0.1:0",
        "127.0.0.1:65536",
        "bad",
    ] {
        assert!(parse_address(bad).is_err(), "{bad}");
    }
}

#[test]
fn two_families_preserve_peer_identity_binary_frames_and_order() {
    let mut host = Transport::host(0, "room").unwrap();
    let (mut a, first) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "room");
    let second_addr = if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
        Ipv6Addr::LOCALHOST.into()
    } else {
        Ipv4Addr::LOCALHOST.into()
    };
    let (mut b, second) = join(&mut host, second_addr, "room");
    assert_ne!(first, second);
    assert!(a.send(second, b"spoof").is_err());
    a.send(HOST, b"a").unwrap();
    b.send(HOST, b"b").unwrap();
    let mut received = BTreeMap::new();
    wait(|| {
        for event in host.poll() {
            if let Event::Message(id, bytes) = event {
                received.insert(id, bytes);
            }
        }
        received.len() == 2
    });
    assert_eq!(received[&first], b"a");
    assert_eq!(received[&second], b"b");

    let payload = vec![0xff; MAX_FRAME];
    assert!(host.send(second, &vec![0; MAX_FRAME + 1]).is_err());
    assert!(host.send(second, &[]).is_err());
    host.send(second, &payload).unwrap();
    host.send(second, &[0, 1, 0]).unwrap();
    let mut frames = Vec::new();
    wait(|| {
        assert!(host.poll().is_empty());
        assert!(a.poll().is_empty());
        for event in b.poll() {
            if let Event::Message(HOST, bytes) = event {
                frames.push(bytes);
            }
        }
        frames.len() == 2
    });
    assert_eq!(frames[0], payload);
    assert_eq!(frames[1], [0, 1, 0]);

    drop(a);
    wait(|| matches!(host.poll().as_slice(), [Event::Disconnected(id, _)] if *id == first));
    assert!(host.send(first, b"old").is_err());
    let (_replacement, third) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "room");
    assert_ne!(third, first);
    host.disconnect(second);
    wait(|| matches!(b.poll().as_slice(), [Event::Disconnected(HOST, _)]));
}

#[test]
fn wrong_password_and_full_room_do_not_emit_connections() {
    let mut host = Transport::host(0, "lan").unwrap();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, host.port()));
    let mut wrong = Transport::join(address, "bad").unwrap();
    wait(|| {
        assert!(host.poll().is_empty());
        matches!(wrong.poll().as_slice(), [Event::Disconnected(HOST, error)] if error.contains("password"))
    });
    let _clients: Vec<_> = (1..ONLINE_INITIAL_SEATS)
        .map(|_| join(&mut host, address.ip(), "lan"))
        .collect();
    let mut extra = Transport::join(address, "lan").unwrap();
    wait(|| {
        assert!(host.poll().is_empty());
        matches!(extra.poll().as_slice(), [Event::Disconnected(HOST, error)] if error.contains("full"))
    });
    assert_eq!(
        host.queues.lock().unwrap().peers.len(),
        ONLINE_INITIAL_SEATS - 1
    );
}

#[test]
fn worker_progresses_without_game_polls_and_counts_wire_bytes() {
    let mut host = Transport::host(0, "wire").unwrap();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, host.port()));
    let mut guest = Transport::join(addr, "wire").unwrap();
    // Neither end pumps a socket. Admission runs even when both games are busy.
    wait(|| {
        guest.traffic(HOST) == (36, 50)
            && host
                .queues
                .lock()
                .unwrap()
                .peers
                .values()
                .any(|peer| peer.ready)
    });
    assert!(matches!(guest.poll().as_slice(), [Event::Connected(HOST)]));
    assert_eq!(guest.peer_addr(HOST), Some(addr));
    let [Event::Connected(id)] = host.poll()[..] else {
        panic!("missing guest")
    };
    assert_eq!(host.peer_addr(id).unwrap().ip(), addr.ip());
    assert_eq!(host.traffic(id), (50, 36));

    // More frames than one network pass or one game poll will consume.
    for value in 0..150u16 {
        guest.send(HOST, &value.to_be_bytes()).unwrap();
    }
    let expected = 36 + 150 * (4 + 2);
    wait(|| host.traffic(id) == (50, expected) && guest.traffic(HOST) == (expected, 50));
    let mut next = 0u16;
    wait(|| {
        let batch = host.poll();
        assert!(batch.len() <= 64);
        for event in batch {
            assert!(matches!(event, Event::Message(from, frame)
                if from == id && frame == next.to_be_bytes()));
            next += 1;
        }
        next == 150
    });
    assert!(host.poll().is_empty());
}

#[test]
fn queued_frames_precede_local_close_and_do_not_leak_into_the_next_room() {
    for explicit_disconnect in [true, false] {
        let mut host = Transport::host(0, "").unwrap();
        let port = host.port();
        let (mut guest, id) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "");
        host.send(id, b"first").unwrap();
        host.send(id, b"final error").unwrap();
        if explicit_disconnect {
            host.disconnect(id);
            assert!(host.send(id, b"stale").is_err());
            assert_eq!(host.peer_addr(id), None);
        }
        drop(host);
        let mut received = Vec::new();
        wait(|| {
            received.extend(guest.poll());
            matches!(received.last(), Some(Event::Disconnected(HOST, _)))
        });
        assert!(matches!(&received[..], [
            Event::Message(HOST, a), Event::Message(HOST, b), Event::Disconnected(HOST, _)
        ] if a == b"first" && b == b"final error"));
        assert!(guest.poll().is_empty());
        assert_eq!(guest.peer_addr(HOST), None);
        let mut replacement = Transport::host(port, "").unwrap();
        assert_eq!(replacement.port(), port);
        assert!(replacement.poll().is_empty());
    }
}

#[test]
fn pending_admission_can_be_cancelled_and_idle_listener_rebound() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut guest = Transport::join(listener.local_addr().unwrap(), "").unwrap();
    guest.disconnect(HOST);
    wait(|| guest.queues.lock().unwrap().peers.is_empty());
    assert!(guest.poll().is_empty());

    let host = Transport::host(0, "").unwrap();
    let port = host.port();
    assert_ne!(port, 0);
    assert!(Transport::host(port, "").is_err());
    drop(host);
    assert_eq!(Transport::host(port, "").unwrap().port(), port);
}

#[test]
fn idle_connections_sleep_and_migration_listeners_ignore_advertisements() {
    let mut host = Transport::host(0, "").unwrap();
    assert!(!host.allow_discovery);
    host.advertise(b"not a new lobby");
    let (mut guest, _) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "");
    host.set_playing(true);
    guest.set_playing(true);
    let passes = || {
        (
            host.queues.lock().unwrap().passes,
            guest.queues.lock().unwrap().passes,
        )
    };
    let before = passes();
    thread::sleep(Duration::from_millis(80));
    let after = passes();
    // Allow for delayed wake notifications and spurious readiness, but
    // persistent writable interest on idle sockets would spin thousands of times.
    assert!(
        after.0 - before.0 < 32 && after.1 - before.1 < 32,
        "{before:?} -> {after:?}"
    );
}

#[test]
fn slow_consumer_retires_only_the_overflowing_sender_after_its_queued_frames() {
    let mut host = Transport::host(0, "").unwrap();
    let (mut sender, id) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "");
    let (mut other, other_id) = join(&mut host, Ipv4Addr::LOCALHOST.into(), "");
    let start = host.traffic(id).1;
    for _ in 0..queue::MAX_FRAMES {
        sender.send(HOST, b"a").unwrap();
    }
    wait(|| host.traffic(id).1 == start + queue::MAX_FRAMES as u64 * 5);
    sender.send(HOST, b"overflow").unwrap();
    wait(|| matches!(sender.poll().as_slice(), [Event::Disconnected(HOST, _)]));
    other.send(HOST, b"still connected").unwrap();
    let mut received = 0;
    let mut closed = false;
    let mut healthy = false;
    wait(|| {
        for event in host.poll() {
            match event {
                Event::Message(from, frame) if from == id && frame == b"a" => received += 1,
                Event::Disconnected(from, reason) if from == id => {
                    assert_eq!(received, queue::MAX_FRAMES);
                    assert!(reason.contains("slow"));
                    closed = true;
                }
                Event::Message(from, frame) if from == other_id && frame == b"still connected" => {
                    healthy = true
                }
                other => panic!("unexpected event {other:?}"),
            }
        }
        closed && healthy
    });
    assert!(host.send(id, b"old").is_err());
    host.send(other_id, b"ok").unwrap();
    wait(|| matches!(other.poll().as_slice(), [Event::Message(HOST, frame)] if frame == b"ok"));
}
