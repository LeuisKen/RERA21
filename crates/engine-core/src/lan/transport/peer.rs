use super::{MAGIC, MAX_FRAME, queue::MAX_BYTES, worker::SOCKET};
use mio::{Interest, Registry, net::TcpStream};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

// The challenge protects the room password from plaintext disclosure and
// replay. This is a LAN admission check, not encryption or host authentication.
#[derive(Clone, Copy)]
enum Admission {
    AwaitChallenge,
    Verify([u8; 40]),
    AwaitApproval,
    Ready,
}

pub(super) struct Peer {
    stream: TcpStream,
    watching_writes: bool,
    pub(super) traffic: (u64, u64),
    admission: Admission,
    input: Vec<u8>,
    output: VecDeque<u8>,
    last_read: Instant,
    last_write: Instant,
    started: Instant,
}

impl Peer {
    pub(super) fn client(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        let now = Instant::now();
        Ok(Self {
            stream,
            watching_writes: false,
            traffic: (0, 0),
            admission: Admission::AwaitChallenge,
            input: Vec::new(),
            output: VecDeque::new(),
            started: now,
            last_read: now,
            last_write: now,
        })
    }

    pub(super) fn server(stream: TcpStream) -> io::Result<Self> {
        let mut peer = Self::client(stream)?;
        let mut challenge = [0; 40];
        challenge[..MAGIC.len()].copy_from_slice(MAGIC);
        SystemRandom::new()
            .fill(&mut challenge[MAGIC.len()..])
            .map_err(|_| io::Error::other("LAN challenge unavailable"))?;
        peer.admission = Admission::Verify(challenge);
        peer.send(&challenge)?;
        Ok(peer)
    }

    pub(super) fn reject_full(stream: TcpStream) {
        if let Ok(mut peer) = Self::client(stream) {
            let _ = peer.send(b"full");
        }
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.admission, Admission::Ready)
    }

    pub(super) fn enqueue(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.output.len() + bytes.len() + 4 > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "LAN peer is too slow",
            ));
        }
        self.output.extend((bytes.len() as u32).to_be_bytes());
        self.output.extend(bytes);
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.enqueue(bytes)?;
        self.flush().map(|_| ())
    }

    pub(super) fn flush(&mut self) -> io::Result<bool> {
        // Keep the unwritten tail, including a partial length prefix.
        for _ in 0..8 {
            if self.output.is_empty() {
                return Ok(false);
            }
            match self.stream.write(self.output.as_slices().0) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.traffic.0 += n as u64;
                    self.output.drain(..n);
                    self.last_write = Instant::now();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(!self.output.is_empty())
    }

    // On Windows a WouldBlock read re-arms all interests. Watching a socket
    // that's already writable would wake the idle worker continuously.
    pub(super) fn update_interest(&mut self, registry: &Registry) -> io::Result<()> {
        let pending = !self.output.is_empty();
        if pending != self.watching_writes {
            let mut interest = Interest::READABLE;
            if pending {
                interest |= Interest::WRITABLE;
            }
            registry.reregister(&mut self.stream, SOCKET, interest)?;
            self.watching_writes = pending;
        }
        Ok(())
    }

    // Return true when we ran out of budget before reaching WouldBlock.
    pub(super) fn poll(
        &mut self,
        key: &hmac::Key,
        messages: &mut Vec<Vec<u8>>,
        playing: bool,
    ) -> io::Result<bool> {
        if (!self.ready() && self.started.elapsed() > Duration::from_secs(10))
            || self.last_read.elapsed() > Duration::from_secs(if playing { 20 } else { 90 })
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.ready()
            && self.output.is_empty()
            && self.last_write.elapsed() > Duration::from_secs(5)
        {
            self.enqueue(&[])?;
        }
        let write_again = self.flush()?;

        // Bound work independently per connection. Never reserve from an
        // untrusted frame length. A partial frame remains until the next poll.
        let mut consumed = 0;
        let mut frames = 0;
        let mut scratch = [0; 8192];
        for _ in 0..16 {
            while self.input.len() - consumed >= 4 {
                let payload = consumed + 4;
                let size =
                    u32::from_be_bytes(self.input[consumed..payload].try_into().unwrap()) as usize;
                if size > MAX_FRAME || (!self.ready() && size > 40) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if self.input.len() - payload < size {
                    break;
                }
                consumed = payload + size;
                let bytes = self.input[payload..consumed].to_vec();
                if self.ready() {
                    // A zero-length frame is a heartbeat.
                    if size != 0 {
                        messages.push(bytes);
                    }
                } else {
                    self.admit(&bytes, key)?;
                }
                self.last_read = Instant::now();
                frames += 1;
                if frames == 64 {
                    self.input.drain(..consumed);
                    return Ok(true);
                }
            }
            self.input.drain(..consumed);
            consumed = 0;
            match self.stream.read(&mut scratch) {
                Ok(0) => return Err(io::ErrorKind::ConnectionAborted.into()),
                Ok(n) => {
                    self.traffic.1 += n as u64;
                    self.input.extend_from_slice(&scratch[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(write_again),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    fn admit(&mut self, bytes: &[u8], key: &hmac::Key) -> io::Result<()> {
        self.admission = match self.admission {
            Admission::AwaitChallenge if bytes == b"full" => {
                return Err(io::Error::other("Room full"));
            }
            Admission::AwaitChallenge if bytes.len() == 40 && bytes.starts_with(MAGIC) => {
                self.send(hmac::sign(key, bytes).as_ref())?;
                Admission::AwaitApproval
            }
            Admission::Verify(challenge) => {
                if hmac::verify(key, &challenge, bytes).is_err() {
                    let _ = self.send(b"denied");
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                self.send(b"ok")?;
                Admission::Ready
            }
            Admission::AwaitApproval if bytes == b"ok" => Admission::Ready,
            Admission::AwaitApproval if bytes == b"denied" => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Wrong room password",
                ));
            }
            _ => return Err(io::Error::other("Incompatible LAN protocol")),
        };
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn fragmented_prefix_and_body_then_oversized_length() {
    use std::net::{Ipv4Addr, TcpListener};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut writer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    writer.set_nodelay(true).unwrap();
    let reader = listener.accept().unwrap().0;
    reader.set_nonblocking(true).unwrap();
    let mut peer = Peer::client(TcpStream::from_std(reader)).unwrap();
    peer.admission = Admission::Ready;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[]);
    let mut events = Vec::new();
    for bytes in [&[0, 0][..], &[0, 2, 7]] {
        writer.write_all(bytes).unwrap();
        peer.poll(&key, &mut events, false).unwrap();
        assert!(events.is_empty());
    }
    writer.write_all(&[8, 255, 255, 255, 255]).unwrap();
    for _ in 0..100 {
        if let Err(error) = peer.poll(&key, &mut events, false) {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(events, [vec![7, 8]]);
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("oversized frame was not rejected");
}

#[cfg(test)]
#[test]
fn read_deadline_shortens_only_during_play() {
    use std::net::{Ipv4Addr, TcpListener};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _writer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let reader = listener.accept().unwrap().0;
    reader.set_nonblocking(true).unwrap();
    let mut peer = Peer::client(TcpStream::from_std(reader)).unwrap();
    peer.admission = Admission::Ready;
    peer.last_read = Instant::now() - Duration::from_secs(21);
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[]);
    assert!(!peer.poll(&key, &mut Vec::new(), false).unwrap());
    assert_eq!(
        peer.poll(&key, &mut Vec::new(), true).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}
