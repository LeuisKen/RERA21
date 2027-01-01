//! Native, host-authoritative LAN transport. Peer IDs belong to TCP connections,
//! never to a seat or a value supplied by a remote player. Only the bounded
//! connect attempt runs off-thread. All later progress happens in poll/send.
mod discovery;
mod peer;
#[cfg(test)]
mod tests;

use discovery::Beacon;
pub(super) use discovery::Discovery;
use peer::Peer;
use rera21_profiles::seats::ONLINE_INITIAL_SEATS;
use ring::hmac;
use socket2::{Domain, Socket, Type};
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

pub(super) type PeerId = u32;
pub(super) const HOST: PeerId = 0;
pub(super) const PORT: u16 = 32121;
const MAGIC: &[u8; 8] = b"RERA21\0\x01";
const MAX_FRAME: usize = 256 * 1024;

#[derive(Debug)]
pub(super) enum Event {
    Connected(PeerId),
    Message(PeerId, Vec<u8>),
    Disconnected(PeerId, String),
}

/// Numeric addresses keep DNS off the render thread. A port on IPv6 requires
/// brackets. Accept numeric interface indices for link-local addresses too.
pub(super) fn parse_address(text: &str) -> io::Result<SocketAddr> {
    let text = text.trim();
    let addr = text
        .parse::<SocketAddr>()
        .ok()
        .or_else(|| {
            text.parse::<IpAddr>()
                .ok()
                .map(|ip| SocketAddr::new(ip, PORT))
        })
        .or_else(|| format!("{text}:{PORT}").parse().ok())
        .or_else(|| format!("[{text}]:{PORT}").parse().ok());
    addr.filter(|a| {
        a.port() != 0
            && !a.ip().is_unspecified()
            && !a.ip().is_multicast()
            && a.ip() != Ipv4Addr::BROADCAST
    })
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid LAN address"))
}

/// Ask the kernel which source it would use for LAN broadcast and the IPv4
/// and IPv6 documentation networks. UDP connect performs a route lookup
/// without sending packets. This finds preferred routes, not every adapter.
pub(super) fn local_ips(port: u16) -> Vec<SocketAddr> {
    let mut found = Vec::new();
    for target in [
        IpAddr::V4(Ipv4Addr::BROADCAST),
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
    ] {
        let any = if target.is_ipv4() {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        };
        let Ok(socket) = UdpSocket::bind((any, 0)) else {
            continue;
        };
        if target == Ipv4Addr::BROADCAST {
            let _ = socket.set_broadcast(true);
        }
        let Ok(mut addr) = socket
            .connect((target, 9))
            .and_then(|_| socket.local_addr())
        else {
            continue;
        };
        addr.set_port(port);
        if !addr.ip().is_unspecified() && !addr.ip().is_loopback() && !found.contains(&addr) {
            found.push(addr);
        }
    }
    found
}

pub(super) struct Transport {
    port: u16,
    listeners: Vec<TcpListener>,
    beacon: Option<Beacon>,
    connecting: Option<Receiver<io::Result<TcpStream>>>,
    key: hmac::Key,
    next_id: PeerId,
    peers: BTreeMap<PeerId, Peer>,
}

impl Transport {
    fn new(port: u16, password: &str) -> Self {
        Self {
            port,
            listeners: Vec::new(),
            beacon: None,
            connecting: None,
            key: hmac::Key::new(hmac::HMAC_SHA256, password.as_bytes()),
            next_id: HOST + 1,
            peers: BTreeMap::new(),
        }
    }

    pub(super) fn host(port: u16, password: &str) -> io::Result<Self> {
        let mut host = Self::new(port, password);
        // Use separate listeners, without relying on OS-specific v4 mapping.
        // Never split a busy port between two rooms on different families.
        for ip in [
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        ] {
            match listen(SocketAddr::new(ip, host.port)) {
                Ok(listener) => {
                    host.port = listener.local_addr()?.port();
                    host.listeners.push(listener);
                }
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
                Err(e) if ip.is_ipv6() && host.listeners.is_empty() => return Err(e),
                Err(_) => (),
            }
        }
        Ok(host)
    }

    pub(super) fn join(addr: SocketAddr, password: &str) -> io::Result<Self> {
        let mut client = Self::new(addr.port(), password);
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("lan-connect".into())
            .spawn(move || {
                let _ = tx.send(TcpStream::connect_timeout(&addr, Duration::from_secs(5)));
            })?;
        client.connecting = Some(rx);
        Ok(client)
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    /// Empty disables discovery. Failure to bind UDP leaves direct join usable.
    pub(super) fn advertise(&mut self, bytes: &[u8]) {
        if self.listeners.is_empty() || bytes.is_empty() || bytes.len() > discovery::MAX_AD {
            self.beacon = None;
        } else {
            self.beacon
                .get_or_insert_with(|| Beacon::new(self.port, &self.listeners))
                .set(bytes);
        }
    }

    pub(super) fn send(&mut self, id: PeerId, bytes: &[u8]) -> io::Result<()> {
        let peer = self
            .peers
            .get_mut(&id)
            .filter(|p| p.ready())
            .ok_or(io::ErrorKind::NotConnected)?;
        if bytes.is_empty() || bytes.len() > MAX_FRAME {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        peer.send(bytes)
    }

    pub(super) fn disconnect(&mut self, id: PeerId) {
        self.peers.remove(&id);
        if id == HOST {
            self.connecting = None;
        }
    }

    pub(super) fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(beacon) = &self.beacon {
            beacon.poll();
        }
        if let Some(rx) = &self.connecting {
            let result = match rx.try_recv() {
                Ok(result) => result.and_then(Peer::client),
                Err(TryRecvError::Empty) => return events,
                Err(TryRecvError::Disconnected) => Err(io::ErrorKind::ConnectionAborted.into()),
            };
            self.connecting = None;
            match result {
                Ok(peer) => {
                    self.peers.insert(HOST, peer);
                }
                Err(e) => events.push(Event::Disconnected(HOST, e.to_string())),
            }
        }
        for listener in &self.listeners {
            for _ in 0..ONLINE_INITIAL_SEATS {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                if self.peers.len() >= ONLINE_INITIAL_SEATS - 1 || self.next_id == PeerId::MAX {
                    Peer::reject_full(stream);
                } else if let Ok(peer) = Peer::server(stream) {
                    self.peers.insert(self.next_id, peer);
                    self.next_id += 1;
                }
            }
        }
        self.peers.retain(|&id, peer| {
            if let Err(error) = peer.poll(id, &self.key, &mut events) {
                // Pre-admission failures never create a lobby participant.
                if id == HOST || peer.ready() {
                    events.push(Event::Disconnected(id, error.to_string()));
                }
                return false;
            }
            true
        });
        events
    }
}

fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(ONLINE_INITIAL_SEATS as i32)?;
    Ok(socket.into())
}
