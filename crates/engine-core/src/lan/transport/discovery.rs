//! Discovery is optional. Search the default LAN interface and loopback, then
//! reply only to the sender. A reply never exceeds the size of its query.
use super::{MAGIC, PORT, worker::SOCKET};
use mio::{Interest, Registry, net::TcpListener};
use ring::rand::{SecureRandom, SystemRandom};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

pub(super) const MAX_AD: usize = 512;
const HEADER: usize = MAGIC.len() + 8 + 2; // version, room nonce, TCP port
const PACKET: usize = HEADER + MAX_AD;
const GROUP: Ipv6Addr = Ipv6Addr::new(0xff12, 0, 0, 0, 0, 0, 0x5241, 0x3231);

fn bind(addr: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, None)?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    let socket: UdpSocket = socket.into();
    if addr.is_ipv4() && addr.port() == 0 {
        let _ = socket.set_broadcast(true);
    } else if addr.is_ipv6() && addr.port() != 0 {
        // A default multicast interface is not available on every platform.
        let _ = socket.join_multicast_v6(&GROUP, 0);
    }
    Ok(socket)
}

fn query() -> [u8; PACKET] {
    let mut bytes = [0; PACKET];
    bytes[..MAGIC.len()].copy_from_slice(MAGIC);
    bytes
}

pub(super) struct Beacon {
    sockets: Vec<mio::net::UdpSocket>,
    response: Vec<u8>,
}

impl Beacon {
    pub(super) fn new(tcp_port: u16, listeners: &[TcpListener], registry: &Registry) -> Self {
        let sockets = listeners
            .iter()
            .filter_map(|listener| {
                let mut addr = listener.local_addr().ok()?;
                addr.set_port(PORT);
                let mut socket = mio::net::UdpSocket::from_std(bind(addr).ok()?);
                registry
                    .register(&mut socket, SOCKET, Interest::READABLE)
                    .ok()?;
                Some(socket)
            })
            .collect();
        let mut response = MAGIC.to_vec();
        let mut nonce = [0; 8];
        let _ = SystemRandom::new().fill(&mut nonce);
        response.extend_from_slice(&nonce);
        response.extend_from_slice(&tcp_port.to_be_bytes());
        Self { sockets, response }
    }

    pub(super) fn set(&mut self, bytes: &[u8]) {
        self.response.truncate(HEADER);
        self.response.extend_from_slice(bytes);
    }

    pub(super) fn poll(&self) -> bool {
        let mut again = false;
        let mut buf = [0; PACKET + 1];
        for socket in &self.sockets {
            for index in 0..16 {
                let Ok((len, sender)) = socket.recv_from(&mut buf) else {
                    break;
                };
                again |= index == 15;
                if buf[..len] == query() {
                    let _ = socket.send_to(&self.response, sender);
                }
            }
        }
        again
    }
}

pub(in crate::lan) struct Discovery {
    sockets: Vec<UdpSocket>,
    sent: Option<Instant>,
    seen: Vec<[u8; 8]>,
}

impl Discovery {
    pub(in crate::lan) fn new() -> io::Result<Self> {
        let sockets: Vec<_> = [
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        ]
        .into_iter()
        .filter_map(|ip| bind(SocketAddr::new(ip, 0)).ok())
        .collect();
        if sockets.is_empty() {
            return Err(io::Error::other("LAN discovery unavailable"));
        }
        Ok(Self {
            sockets,
            sent: None,
            seen: Vec::new(),
        })
    }

    pub(in crate::lan) fn poll(&mut self) -> Vec<(SocketAddr, Vec<u8>)> {
        if self
            .sent
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.sent = Some(Instant::now());
            self.seen.clear();
            for socket in &self.sockets {
                if socket.local_addr().is_ok_and(|addr| addr.is_ipv4()) {
                    let _ = socket.send_to(&query(), (Ipv4Addr::LOCALHOST, PORT));
                    let _ = socket.send_to(&query(), (Ipv4Addr::BROADCAST, PORT));
                } else {
                    let _ = socket.send_to(&query(), (Ipv6Addr::LOCALHOST, PORT));
                    let _ = socket.send_to(&query(), (GROUP, PORT));
                }
            }
        }
        let mut found = Vec::new();
        let mut buf = [0; PACKET + 1];
        for socket in &self.sockets {
            for _ in 0..32 {
                let Ok((len, mut sender)) = socket.recv_from(&mut buf) else {
                    break;
                };
                if !(HEADER + 1..=PACKET).contains(&len) || !buf.starts_with(MAGIC) {
                    continue;
                }
                let nonce = buf[MAGIC.len()..HEADER - 2].try_into().unwrap();
                let port = u16::from_be_bytes(buf[HEADER - 2..HEADER].try_into().unwrap());
                if port == 0 || self.seen.len() >= 64 || self.seen.contains(&nonce) {
                    continue;
                }
                self.seen.push(nonce);
                // Only the TCP port comes from the packet. Preserve the
                // datagram source, including link-local IPv6 scope.
                sender.set_port(port);
                found.push((sender, buf[HEADER..len].to_vec()));
            }
        }
        found
    }
}

#[cfg(test)]
#[test]
fn local_discovery_uses_datagram_source_and_advertised_tcp_port_once() {
    // Use only loopback and ephemeral ports so tests never scan an actual LAN.
    let poll = mio::Poll::new().unwrap();
    let mut beacon = Beacon::new(4567, &[], poll.registry());
    beacon.set(b"room");
    let host = bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let address = host.local_addr().unwrap();
    beacon.sockets.push(mio::net::UdpSocket::from_std(host));
    let mut browser = Discovery::new().unwrap();
    browser.sent = Some(Instant::now());
    let client = &browser.sockets[0];
    client.send_to(b"invalid", address).unwrap();
    client.send_to(&query(), address).unwrap();
    client.send_to(&query(), address).unwrap();
    let mut rooms = Vec::new();
    for _ in 0..100 {
        beacon.poll();
        rooms.extend(browser.poll());
        if !rooms.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        rooms,
        vec![(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 4567)),
            b"room".to_vec()
        )]
    );
}
