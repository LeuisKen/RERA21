//! Manual loopback byte measurement. Exercise the current encoder with and
//! without selection reuse. Exclude admission, receipts and telemetry. TCP/IP
//! headers are outside the socket counters.
use super::*;
use crate::lan::turn::{Input, Pending, Stream};
use rera21_match::battle::Request;

const ORDERS: usize = 128;
const UNITS: u32 = 4096;

fn measure(reuse: bool) -> (u64, u64) {
    let mut uploads = Vec::new();
    let mut commits = Vec::new();
    let mut pending = Pending::default();
    let (mut up, mut down) = (Stream::default(), Stream::default());
    let (mut server, mut client) = (Stream::default(), Stream::default());
    for tick in 0..ORDERS {
        let order = Input::Order(Request::Move {
            ids: (0..UNITS).collect(),
            x: tick as i32,
            y: 2,
        })
        .pack()
        .unwrap();
        let mut submit = vec![1]; // SUBMIT
        if reuse {
            let encoded = up.order(1, &order, true).unwrap();
            assert_eq!(server.order(1, &encoded, false).unwrap().as_ref(), &order);
            submit.extend_from_slice(&encoded);
        } else {
            submit.extend_from_slice(&order);
        }
        uploads.push(submit);
        pending.push(1, order).unwrap();
        let full = pending.seal(tick as u32);
        commits.push(if reuse {
            let encoded = down.frame(&full, true).unwrap();
            assert_eq!(client.frame(&encoded, false).unwrap().as_ref(), &full);
            encoded.into_owned()
        } else {
            full
        });
    }

    let mut host = Transport::host(0, "measurement").unwrap();
    let mut clients: Vec<_> = (1..ONLINE_INITIAL_SEATS)
        .map(|_| join(&mut host, Ipv4Addr::LOCALHOST.into(), "measurement"))
        .collect();
    let base: Vec<_> = clients.iter().map(|(_, id)| host.traffic(*id)).collect();
    let (sender, sender_id) = &mut clients[0];
    for payload in &uploads {
        sender.send(HOST, payload).unwrap();
    }
    let mut n = 0;
    wait(|| {
        for event in host.poll() {
            assert!(matches!(event, Event::Message(id, b) if id == *sender_id && b == uploads[n]));
            n += 1;
        }
        n == ORDERS
    });
    for packet in &commits {
        for (_, id) in &clients {
            host.send(*id, packet).unwrap();
        }
    }
    let mut upload_bytes = 0;
    let mut broadcast_bytes = 0;
    for ((guest, id), (tx0, rx0)) in clients.iter_mut().zip(base) {
        let mut n = 0;
        wait(|| {
            for event in guest.poll() {
                assert!(matches!(event, Event::Message(HOST, b) if b == commits[n]));
                n += 1;
            }
            let (tx, rx) = host.traffic(*id);
            n == ORDERS && guest.traffic(HOST) == (rx, tx)
        });
        let (tx, rx) = host.traffic(*id);
        upload_bytes += rx - rx0;
        broadcast_bytes += tx - tx0;
    }
    let framed = |frames: &[Vec<u8>]| frames.iter().map(|b| b.len() as u64 + 4).sum::<u64>();
    assert_eq!(upload_bytes, framed(&uploads));
    assert_eq!(broadcast_bytes, framed(&commits) * clients.len() as u64);
    println!(
        "selection_reuse={reuse} units={UNITS} orders={ORDERS} recipients={} upload_bytes={upload_bytes} broadcast_bytes={broadcast_bytes}",
        clients.len()
    );
    (upload_bytes, broadcast_bytes)
}

#[test]
#[ignore = "manual full-room loopback transport measurement"]
fn repeated_moves_unicast_and_broadcast() {
    let full = measure(false);
    let cached = measure(true);
    assert!(cached.0 < full.0 && cached.1 < full.1);
}
