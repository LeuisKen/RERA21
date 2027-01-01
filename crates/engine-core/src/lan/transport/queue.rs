//! Bounded per-connection queues. Take the socket work out of the queue before
//! doing any I/O, so a stalled connection cannot hold the game thread's lock.
use super::{Event, HOST, PeerId};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::SocketAddr,
};

pub(super) const MAX_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_FRAMES: usize = 512;

#[derive(Default)]
pub(super) struct Frames {
    bytes: usize,
    frames: VecDeque<Vec<u8>>,
}

impl Frames {
    pub(super) fn push(&mut self, frame: Vec<u8>) -> io::Result<()> {
        let size = 4 + frame.len();
        if self.frames.len() >= MAX_FRAMES || self.bytes + size > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "LAN peer is too slow",
            ));
        }
        self.bytes += size;
        self.frames.push_back(frame);
        Ok(())
    }

    pub(super) fn pop(&mut self) -> Option<Vec<u8>> {
        let frame = self.frames.pop_front()?;
        self.bytes -= 4 + frame.len();
        Some(frame)
    }
}

pub(super) struct Connection {
    pub addr: SocketAddr,
    pub traffic: (u64, u64),
    pub incoming: Frames,
    pub outgoing: Frames,
    pub ready: bool,
    pub closing: bool,
    pub error: Option<String>,
    announced: bool,
}

impl Connection {
    pub(super) fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            traffic: (0, 0),
            incoming: Frames::default(),
            outgoing: Frames::default(),
            ready: false,
            closing: false,
            error: None,
            announced: false,
        }
    }

    pub(super) fn connected(&self) -> bool {
        self.announced && !self.closing && self.error.is_none()
    }

    fn drain(&mut self, id: PeerId, events: &mut Vec<Event>) -> bool {
        if self.closing {
            return self.error.is_none();
        }
        if self.ready && !self.announced {
            events.push(Event::Connected(id));
            self.announced = true;
        }
        // A burst from one connection must leave room for other players in
        // the same game update. Report the terminal error after its last frame.
        for _ in 0..64 {
            let Some(bytes) = self.incoming.pop() else {
                break;
            };
            events.push(Event::Message(id, bytes));
        }
        if self.incoming.frames.is_empty()
            && let Some(reason) = self.error.take()
        {
            if self.ready || id == HOST {
                events.push(Event::Disconnected(id, reason));
            }
            return false;
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Queues {
    pub peers: BTreeMap<PeerId, Connection>,
    pub advertise: Option<Vec<u8>>,
    pub stop: bool,
    pub playing: bool,
    #[cfg(test)]
    pub passes: u64,
}

impl Queues {
    pub(super) fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        self.peers.retain(|&id, peer| peer.drain(id, &mut events));
        events
    }
}

#[cfg(test)]
#[test]
fn queue_limits_count_prefixes_and_reclaim_space_in_fifo_order() {
    let mut tiny = Frames::default();
    for n in 0..MAX_FRAMES {
        tiny.push(n.to_be_bytes().to_vec()).unwrap();
    }
    assert_eq!(
        tiny.push(vec![1]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for n in 0..MAX_FRAMES {
        assert_eq!(tiny.pop().unwrap(), n.to_be_bytes());
    }
    assert!(tiny.pop().is_none());

    let mut large = Frames::default();
    for _ in 0..8 {
        large.push(vec![2; MAX_BYTES / 8 - 4]).unwrap();
    }
    assert_eq!(
        large.push(vec![3]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    large.pop().unwrap();
    large.push(vec![4; MAX_BYTES / 8 - 4]).unwrap();
    assert_eq!(large.bytes, MAX_BYTES);
}
