//! Native, host-authoritative LAN transport. Peer IDs belong to TCP connections,
//! never to a seat or a value supplied by a remote player. One worker owns all
//! room sockets. The game only enqueues frames and drains completed events.
mod discovery;
mod peer;
mod queue;
#[cfg(test)]
mod tests;
mod worker;

pub(super) use discovery::Discovery;
use queue::Queues;
use rera21_profiles::seats::ONLINE_INITIAL_SEATS;
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket},
    sync::{Arc, Mutex},
};
use worker::Worker;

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
    allow_discovery: bool,
    queues: Arc<Mutex<Queues>>,
    worker: Worker,
}

impl Transport {
    pub(super) fn host(port: u16, password: &str) -> io::Result<Self> {
        // The ephemeral port chosen for IPv4 can already belong to an
        // IPv6-only listener. Retry both sockets together, never split ports.
        let allow_discovery = port != 0;
        let mut retries = if port == 0 { 8 } else { 0 };
        let (port, listeners) = loop {
            match bind_listeners(port) {
                Err(e) if e.kind() == io::ErrorKind::AddrInUse && retries > 0 => retries -= 1,
                result => break result?,
            }
        };
        let queues = Arc::new(Mutex::new(Queues::default()));
        let worker = Worker::start(queues.clone(), password, port, listeners, None)?;
        Ok(Self {
            port,
            allow_discovery,
            queues,
            worker,
        })
    }

    pub(super) fn join(addr: SocketAddr, password: &str) -> io::Result<Self> {
        let queues = Arc::new(Mutex::new(Queues::default()));
        let worker = Worker::start(
            queues.clone(),
            password,
            addr.port(),
            Vec::new(),
            Some(addr),
        )?;
        Ok(Self {
            port: addr.port(),
            allow_discovery: false,
            queues,
            worker,
        })
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn peer_addr(&self, id: PeerId) -> Option<SocketAddr> {
        self.queues
            .lock()
            .unwrap()
            .peers
            .get(&id)
            .filter(|peer| peer.connected())
            .map(|peer| peer.addr)
    }

    /// Successful socket writes and reads, including admission and frame headers.
    pub(super) fn traffic(&self, id: PeerId) -> (u64, u64) {
        self.queues
            .lock()
            .unwrap()
            .peers
            .get(&id)
            .map_or((0, 0), |peer| peer.traffic)
    }

    /// A vanished player must not strand the match behind the loading timeout.
    pub(super) fn set_playing(&mut self, playing: bool) {
        self.queues.lock().unwrap().playing = playing;
        self.worker.wake();
    }

    /// Empty disables discovery. Only the most recent revision is needed.
    pub(super) fn advertise(&mut self, bytes: &[u8]) {
        // A migration listener uses an ephemeral TCP port and must never
        // take the room browser's UDP port, even when promoted to host.
        if !self.allow_discovery {
            return;
        }
        let bytes = if bytes.len() <= discovery::MAX_AD {
            bytes
        } else {
            &[]
        };
        self.queues.lock().unwrap().advertise = Some(bytes.to_vec());
        self.worker.wake();
    }

    pub(super) fn send(&mut self, id: PeerId, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_FRAME {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let frame = bytes.to_vec();
        self.queues
            .lock()
            .unwrap()
            .peers
            .get_mut(&id)
            .filter(|peer| peer.connected())
            .ok_or(io::ErrorKind::NotConnected)?
            .outgoing
            .push(frame)?;
        self.worker.wake();
        Ok(())
    }

    pub(super) fn disconnect(&mut self, id: PeerId) {
        if let Some(peer) = self.queues.lock().unwrap().peers.get_mut(&id) {
            peer.closing = true;
        }
        self.worker.wake();
    }

    pub(super) fn poll(&mut self) -> Vec<Event> {
        self.queues.lock().unwrap().poll()
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.queues.lock().unwrap().stop = true;
        // The worker only uses nonblocking sockets. Wait for it to release
        // all listeners so the very next room can reuse the same port.
        self.worker.shutdown();
    }
}

fn bind_listeners(mut port: u16) -> io::Result<(u16, Vec<TcpListener>)> {
    let mut listeners = Vec::new();
    // Use separate listeners, without relying on OS-specific v4 mapping.
    // Never split a busy port between two rooms on different families.
    for ip in [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    ] {
        match listen(SocketAddr::new(ip, port)) {
            Ok(listener) => {
                port = listener.local_addr()?.port();
                listeners.push(listener);
            }
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
            Err(e) if ip.is_ipv6() && listeners.is_empty() => return Err(e),
            Err(_) => (),
        }
    }
    Ok((port, listeners))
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
