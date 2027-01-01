use super::*;
use std::time::Instant;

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
    assert_eq!(host.peers.len(), ONLINE_INITIAL_SEATS - 1);
}
