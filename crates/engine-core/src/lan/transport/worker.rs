//! One readiness loop per room, including the cancellable client connect.
//! A room has at most eleven clients. On any wake, give each a bounded pass
//! before sleeping again. No simulation code or callbacks run here.
use super::{
    HOST, PeerId,
    discovery::Beacon,
    peer::Peer,
    queue::{Connection, Queues},
};
use mio::{
    Events, Interest, Poll, Token, Waker,
    net::{TcpListener, TcpStream},
};
use rera21_profiles::seats::ONLINE_INITIAL_SEATS;
use ring::hmac;
use std::{
    collections::BTreeMap,
    io,
    net::{self, SocketAddr},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const WAKE: Token = Token(0);
pub(super) const SOCKET: Token = Token(1);
const STREAM: Interest = Interest::READABLE.add(Interest::WRITABLE);
type Shared = Arc<Mutex<Queues>>;

pub(super) struct Worker {
    wake: Waker,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn start(
        queues: Shared,
        password: &str,
        port: u16,
        listeners: Vec<net::TcpListener>,
        remote: Option<SocketAddr>,
    ) -> io::Result<Self> {
        let poll = Poll::new()?;
        let wake = Waker::new(poll.registry(), WAKE)?;
        let mut listeners: Vec<_> = listeners.into_iter().map(TcpListener::from_std).collect();
        for listener in &mut listeners {
            poll.registry()
                .register(listener, SOCKET, Interest::READABLE)?;
        }
        if let Some(addr) = remote {
            queues
                .lock()
                .unwrap()
                .peers
                .insert(HOST, Connection::new(addr));
        }
        let mut network = Network {
            poll,
            queues,
            port,
            listeners,
            key: hmac::Key::new(hmac::HMAC_SHA256, password.as_bytes()),
            next_id: HOST + 1,
            peers: BTreeMap::new(),
            beacon: None,
        };
        let handle = thread::Builder::new()
            .name("lan-io".into())
            .spawn(move || {
                if let Err(error) = network.run(remote) {
                    for peer in network.queues.lock().unwrap().peers.values_mut() {
                        peer.error.get_or_insert_with(|| error.to_string());
                    }
                }
            })?;
        Ok(Self {
            wake,
            handle: Some(handle),
        })
    }

    pub(super) fn wake(&self) {
        let _ = self.wake.wake();
    }

    pub(super) fn shutdown(&mut self) {
        self.wake();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Network {
    poll: Poll,
    queues: Shared,
    key: hmac::Key,
    port: u16,
    listeners: Vec<TcpListener>,
    beacon: Option<Beacon>,
    next_id: PeerId,
    peers: BTreeMap<PeerId, Peer>,
}

impl Network {
    fn connect(&mut self, addr: SocketAddr, events: &mut Events) -> io::Result<()> {
        let mut stream = TcpStream::connect(addr)?;
        self.poll.registry().register(&mut stream, SOCKET, STREAM)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            {
                let mut queues = self.queues.lock().unwrap();
                if queues.stop || queues.peers[&HOST].closing {
                    queues.peers.remove(&HOST);
                    return Ok(());
                }
            }
            let Some(timeout) = deadline.checked_duration_since(Instant::now()) else {
                return Err(io::ErrorKind::TimedOut.into());
            };
            self.wait(events, Some(timeout))?;
            if !events.iter().any(|event| event.token() == SOCKET) {
                continue;
            }
            if let Some(error) = stream.take_error()? {
                return Err(error);
            }
            match stream.peer_addr() {
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::NotConnected => continue,
                Err(e) => return Err(e),
            }
        }
        self.poll
            .registry()
            .reregister(&mut stream, SOCKET, Interest::READABLE)?;
        self.peers.insert(HOST, Peer::client(stream)?);
        Ok(())
    }

    fn wait(&mut self, events: &mut Events, timeout: Option<Duration>) -> io::Result<()> {
        match self.poll.poll(events, timeout) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(()),
            result => result,
        }
    }

    fn run(&mut self, remote: Option<SocketAddr>) -> io::Result<()> {
        let mut events = Events::with_capacity(32);
        if let Some(addr) = remote {
            self.connect(addr, &mut events)?;
        }
        loop {
            let (stop, advertise) = {
                let mut queues = self.queues.lock().unwrap();
                #[cfg(test)]
                {
                    queues.passes += 1;
                }
                (queues.stop, queues.advertise.take())
            };
            let mut again = false;
            if !stop && !self.listeners.is_empty() {
                if let Some(bytes) = advertise {
                    if bytes.is_empty() {
                        self.beacon = None;
                    } else {
                        self.beacon
                            .get_or_insert_with(|| {
                                Beacon::new(self.port, &self.listeners, self.poll.registry())
                            })
                            .set(&bytes);
                    }
                }
                again |= self.beacon.as_ref().is_some_and(Beacon::poll);
                again |= self.accept();
            }
            self.peers.retain(|&id, peer| {
                match advance(
                    &self.queues,
                    id,
                    peer,
                    &self.key,
                    self.poll.registry(),
                    stop,
                ) {
                    Some(more) => {
                        again |= more;
                        true
                    }
                    None => false,
                }
            });
            if stop || (remote.is_some() && self.peers.is_empty()) {
                return Ok(());
            }
            // Edge-triggered readiness: if a pass hit its work budget, drain
            // the rest without waiting for a second edge. An empty listener
            // needs no timer, connected sockets need heartbeat/expiry checks.
            let timeout = if again {
                Some(Duration::ZERO)
            } else if self.peers.is_empty() {
                None
            } else {
                Some(Duration::from_secs(1))
            };
            self.wait(&mut events, timeout)?;
        }
    }

    fn accept(&mut self) -> bool {
        let mut again = false;
        for listener in &self.listeners {
            for index in 0..ONLINE_INITIAL_SEATS {
                let Ok((mut stream, addr)) = listener.accept() else {
                    break;
                };
                again |= index + 1 == ONLINE_INITIAL_SEATS;
                // Retired connections count until the game consumes their
                // terminal event. Reconnect churn cannot grow this map.
                if self.queues.lock().unwrap().peers.len() >= ONLINE_INITIAL_SEATS - 1
                    || self.next_id == PeerId::MAX
                {
                    Peer::reject_full(stream);
                    continue;
                }
                if self
                    .poll
                    .registry()
                    .register(&mut stream, SOCKET, Interest::READABLE)
                    .is_ok()
                    && let Ok(peer) = Peer::server(stream)
                {
                    self.queues
                        .lock()
                        .unwrap()
                        .peers
                        .insert(self.next_id, Connection::new(addr));
                    self.peers.insert(self.next_id, peer);
                    self.next_id += 1;
                }
            }
        }
        again
    }
}

// None retires the socket. A local close is ordered after previously queued
// writes, including a final room error followed immediately by disconnect.
fn advance(
    queues: &Mutex<Queues>,
    id: PeerId,
    peer: &mut Peer,
    key: &hmac::Key,
    registry: &mio::Registry,
    stop: bool,
) -> Option<bool> {
    let (mut outgoing, closing, playing) = {
        let mut queues = queues.lock().unwrap();
        let connection = queues.peers.get_mut(&id)?;
        (
            std::mem::take(&mut connection.outgoing),
            stop || connection.closing,
            queues.playing,
        )
    };
    let mut messages = Vec::new();
    let mut result = (|| {
        while let Some(bytes) = outgoing.pop() {
            peer.enqueue(&bytes)?;
        }
        if closing {
            return peer.flush();
        }
        let more = peer.poll(key, &mut messages, playing)?;
        peer.update_interest(registry)?;
        Ok(more)
    })();
    let mut queues = queues.lock().unwrap();
    if closing {
        queues.peers.remove(&id);
        return None;
    }
    let connection = queues.peers.get_mut(&id)?;
    connection.traffic = peer.traffic;
    connection.ready = peer.ready();
    for bytes in messages {
        if let Err(error) = connection.incoming.push(bytes) {
            result = Err(error);
            break;
        }
    }
    match result {
        Ok(more) => Some(more),
        Err(error) => {
            if connection.closing || (!connection.ready && id != HOST) {
                queues.peers.remove(&id);
            } else {
                connection.error = Some(error.to_string());
            }
            None
        }
    }
}
