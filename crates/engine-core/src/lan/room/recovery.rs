//! Battle-only coordinator changes. Freeze sealing, reconcile the bounded
//! suffix of the original stream, then require a matching state and transcript
//! from every survivor before accepting any new orders.
use super::*;
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{self, KeyPair},
};
use sha2::{Digest, Sha256};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Contact {
    address: SocketAddr,
    key: [u8; 32],
    admission: String,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Change {
    Offer(u32, Contact),
    Acknowledge(u32),
    Cancel(u32),
    Challenge([u8; 32]),
    Prove(Vec<u8>),
    Identify(usize, u32, u32, [u8; 32], Vec<u8>),
    Fetch(u32),
    CatchUp(u32, u32),
    Confirm(u32, u64, [u8; 32]),
    Resume(u32),
}

struct Election {
    started: Instant,
    last_join: Instant,
    electorate: u32,
    verify: Option<[u8; 32]>,
    verified: bool,
    expected: u32,
    challenges: BTreeMap<PeerId, [u8; 32]>,
    positions: BTreeMap<usize, u32>,
    target: Option<u32>,
    supplier: Option<PeerId>,
    confirms: BTreeMap<usize, (u64, [u8; 32])>,
    sent: bool,
}

#[derive(Default)]
pub(super) struct Migration {
    pub(super) owner: usize,
    pub(super) members: u32,
    epoch: u32,
    offer: Option<(Instant, u32)>,
    identity: Option<signature::Ed25519KeyPair>,
    contacts: BTreeMap<usize, Contact>,
    standby: Option<Transport>,
    election: Option<Election>,
    history: VecDeque<Vec<u8>>,
    digest: [u8; 32],
}

// Two remaining players have no third witness. On a broken link only
// the designated successor may continue. Larger groups require a majority.
fn majority(mask: u32, electorate: u32, owner: usize) -> bool {
    mask & (1 << owner) != 0
        && (mask.count_ones() * 2 > electorate.count_ones() || electorate.count_ones() == 2)
}

fn random() -> Result<[u8; 32]> {
    let mut result = [0; 32];
    SystemRandom::new()
        .fill(&mut result)
        .map_err(|_| "LAN entropy unavailable")?;
    Ok(result)
}
fn packet_for(change: Change) -> Vec<u8> {
    packet(Msg::Change(change))
}
fn proof(nonce: [u8; 32], row: usize, epoch: u32, next: u32) -> Vec<u8> {
    let mut data = b"RERA21 LAN resume".to_vec();
    data.extend(nonce);
    data.push(row as u8);
    data.extend(epoch.to_le_bytes());
    data.extend(next.to_le_bytes());
    data
}
impl Migration {
    pub(super) fn listen(&mut self) -> Result<Contact> {
        use base64::Engine;
        let admission = base64::engine::general_purpose::STANDARD.encode(random()?);
        let standby = Transport::host(0, &admission).map_err(err)?;
        let identity = signature::Ed25519KeyPair::from_seed_unchecked(&random()?)
            .map_err(|_| "No LAN identity")?;
        let key = identity.public_key().as_ref().try_into().unwrap();
        let address = SocketAddr::from(([0, 0, 0, 0], standby.port()));
        self.identity = Some(identity);
        self.standby = Some(standby);
        Ok(Contact {
            address,
            key,
            admission,
        })
    }
    pub(super) fn insert(&mut self, row: usize, mut c: Contact, addr: SocketAddr) -> Result<()> {
        let port = c.address.port();
        if port == 0 || c.admission.len() != 44 {
            return Err("Bad standby endpoint".into());
        }
        c.address = addr;
        c.address.set_port(port);
        self.contacts.insert(row, c);
        Ok(())
    }
    pub(super) fn roster(&self) -> BTreeMap<usize, Contact> {
        self.contacts.clone()
    }
    pub(super) fn accept_roster(
        &mut self,
        roster: BTreeMap<usize, Contact>,
        mask: u32,
        local: usize,
    ) -> Result<()> {
        let mut found = 1u32;
        for (&row, c) in &roster {
            if row == 0
                || row >= ONLINE_INITIAL_SEATS
                || transport::parse_address(&c.address.to_string()).is_err()
                || c.admission.len() != 44
            {
                return Err("Invalid fallback roster".into());
            }
            found |= 1 << row;
        }
        if found != mask
            || roster.get(&local).map(|c| c.key.as_slice())
                != self.identity.as_ref().map(|k| k.public_key().as_ref())
        {
            return Err("Standby membership mismatch".into());
        }
        self.contacts = roster;
        Ok(())
    }
    pub(super) fn active(&self) -> bool {
        self.election.is_some()
    }
    pub(super) fn remember(&mut self, bytes: Vec<u8>, turn: &Turn) {
        for (row, input) in turn {
            if matches!(input, Input::Drop) {
                self.members &= !(1 << row)
            }
        }
        self.digest = Sha256::new()
            .chain_update(self.digest)
            .chain_update(&bytes)
            .finalize()
            .into();
        if self.history.len() >= turn::WINDOW as usize {
            self.history.pop_front();
        }
        self.history.push_back(bytes);
    }
    pub(super) fn offered(&self) -> bool {
        self.offer.is_some()
    }
    fn successor(&self) -> Result<usize> {
        (1..ONLINE_INITIAL_SEATS)
            .map(|n| (self.owner + n) % ONLINE_INITIAL_SEATS)
            .find(|row| self.members & (1 << row) != 0)
            .ok_or_else(|| "No connected successor".into())
    }
}
impl Link {
    pub(crate) fn handoff(&mut self) -> Result<()> {
        if !self.host
            || !self.playing()
            || self.migration.active()
            || self.migration.offered()
            || self.peers.is_empty()
            || self.peers.len() + 1 != self.migration.members.count_ones() as usize
        {
            return Err("Host transfer unavailable".into());
        }
        self.migration.successor()?;
        let c = self.migration.listen()?;
        self.migration.offer = Some((Instant::now(), 1 << self.local()));
        self.meters.display.migrating = true;
        self.broadcast(&packet_for(Change::Offer(self.migration.epoch, c)))?;
        self.check_offer()
    }
    // Keep the old route open until all clients have saved the outgoing
    // owner's new endpoint. TCP close after the acknowledgments commits it.
    pub(super) fn check_offer(&mut self) -> Result<()> {
        let Some((start, votes)) = self.migration.offer else {
            return Ok(());
        };
        if !self.host {
            return Ok(());
        }
        if self.peers.len() + 1 != self.migration.members.count_ones() as usize
            || start.elapsed() > Duration::from_secs(12)
        {
            self.migration.offer = None;
            self.migration.standby = None;
            self.meters.display.migrating = false;
            self.broadcast(&packet_for(Change::Cancel(self.migration.epoch)))?;
        } else if votes == self.migration.members {
            self.transfer(true)?;
        }
        Ok(())
    }
    pub(super) fn transfer(&mut self, planned: bool) -> Result<()> {
        let local = self.local();
        let old = self.migration.owner;
        let new = self.migration.successor()?;
        let expected = if planned {
            self.migration.members
        } else {
            self.migration.members & !(1 << old)
        };
        let original = self.migration.members.count_ones();
        if original > 2 && expected.count_ones() * 2 <= original {
            return Err("LAN majority lost".into());
        }
        let mut positions = BTreeMap::new();
        positions.insert(local, self.next);
        let m = &mut self.migration;
        let mut io = if local == new {
            m.standby.take().ok_or("Standby unavailable")?
        } else {
            let c = m.contacts.get(&new).ok_or("Missing successor address")?;
            self.upstream = Some(c.address);
            Transport::join(c.address, &c.admission).map_err(err)?
        };
        io.set_playing(true);
        m.owner = new;
        m.offer = None;
        m.epoch = m.epoch.checked_add(1).ok_or("Too many transfers")?;
        m.election = Some(Election {
            electorate: m.members,
            verify: None,
            verified: local == new,
            expected,
            started: Instant::now(),
            last_join: Instant::now(),
            challenges: BTreeMap::new(),
            positions,
            target: None,
            supplier: None,
            confirms: BTreeMap::new(),
            sent: false,
        });
        self.io = Some(io);
        self.host = local == new;
        self.peers.clear();
        self.pending = Pending::default();
        self.upload = turn::Stream::default();
        self.download = turn::Stream::default();
        self.waiting = None;
        self.meters.display.migrating = true;
        self.meters.display.host = new;
        self.progress()
    }
    fn progress(&mut self) -> Result<()> {
        let Some(e) = &mut self.migration.election else {
            return Ok(());
        };
        if self.host && e.target.is_none() {
            let joined = e.positions.keys().fold(0u32, |mask, row| mask | (1 << row));
            if joined != e.expected
                && (e.last_join.elapsed() < Duration::from_secs(5)
                    || !majority(joined, e.electorate, self.migration.owner))
            {
                return Ok(());
            }
            e.expected = joined;
            let (&source, &target) = e.positions.iter().max_by_key(|(_, pos)| *pos).unwrap();
            if e.positions.values().any(|&pos| target - pos > turn::WINDOW) {
                return Err("Missing LAN history".into());
            }
            e.target = Some(target);
            e.supplier = self
                .peers
                .iter()
                .find_map(|(&id, &row)| (row == source).then_some(id));
        }
        let Some(target) = e.target else {
            return Ok(());
        };
        if self.next < target {
            let id = if self.host {
                e.supplier.ok_or("Missing LAN source")?
            } else {
                HOST
            };
            return self.send(id, &packet_for(Change::Fetch(self.next)));
        }
        if self.host {
            let msg = packet_for(Change::CatchUp(target, e.expected));
            for &peer in self.peers.keys() {
                self.io.as_mut().unwrap().send(peer, &msg).map_err(err)?;
            }
        }
        Ok(())
    }
    pub(super) fn receive_tail(&mut self, id: PeerId, b: &[u8]) -> Result<()> {
        let e = self.migration.election.as_ref().ok_or("Not migrating")?;
        if !e.target.is_some_and(|n| self.next < n) || (self.host && e.supplier != Some(id)) {
            return Err("Unexpected recovery turn".into());
        }
        self.accept_turn(b.to_owned())?;
        self.progress()
    }
    pub(super) fn change(&mut self, id: PeerId, msg: Change) -> Result<()> {
        if !self.playing() {
            return Err("Not in battle".into());
        }
        let local = self.local();
        let m = &mut self.migration;
        if let Change::Offer(epoch, c) = msg {
            if self.host || epoch != m.epoch || m.active() {
                return Err("Bad handoff".into());
            }
            let addr = self.upstream.ok_or("Missing outgoing host")?;
            m.insert(m.owner, c, addr)?;
            m.offer = Some((Instant::now(), 0));
            self.meters.display.migrating = true;
            return self.send_to_host(&packet_for(Change::Acknowledge(epoch)));
        }
        if let Change::Acknowledge(epoch) = msg
            && self.host
            && epoch == m.epoch
        {
            if let Some((_, votes)) = m.offer.as_mut() {
                *votes |= 1 << *self.peers.get(&id).ok_or("Unknown voter")?;
            }
            return Ok(());
        }
        if let Change::Cancel(epoch) = msg
            && !self.host
            && epoch == m.epoch
            && !m.active()
        {
            m.offer = None;
            self.meters.display.migrating = false;
            return Ok(());
        }
        let e = m.election.as_mut().ok_or("No election")?;
        match msg {
            Change::Challenge(nonce) if !self.host && e.verify.is_none() && !e.verified => {
                let reply = random()?;
                e.verify = Some(reply);
                let sign = m
                    .identity
                    .as_ref()
                    .ok_or("Missing identity")?
                    .sign(&proof(nonce, local, m.epoch, self.next));
                self.send(
                    HOST,
                    &packet_for(Change::Identify(
                        local,
                        self.migration.epoch,
                        self.next,
                        reply,
                        sign.as_ref().to_vec(),
                    )),
                )
            }
            Change::Prove(sig) if !self.host && !e.verified => {
                let nonce = e.verify.take().ok_or("Unsolicited proof")?;
                let key = m.contacts.get(&m.owner).ok_or("Unknown successor")?.key;
                signature::UnparsedPublicKey::new(&signature::ED25519, key)
                    .verify(&proof(nonce, m.owner, m.epoch, self.next), &sig)
                    .map_err(|_| "Invalid successor proof")?;
                e.verified = true;
                Ok(())
            }
            Change::Identify(row, epoch, n, reply, signature)
                if self.host && e.target.is_none() =>
            {
                let nonce = e.challenges.remove(&id).ok_or("Unknown connection")?;
                let valid = epoch == m.epoch
                    && row < ONLINE_INITIAL_SEATS
                    && e.expected & (1 << row) != 0
                    && !e.positions.contains_key(&row)
                    && m.contacts.get(&row).is_some_and(|c| {
                        signature::UnparsedPublicKey::new(&signature::ED25519, c.key)
                            .verify(&proof(nonce, row, epoch, n), &signature)
                            .is_ok()
                    });
                if !valid {
                    self.io()?.disconnect(id);
                    return Ok(());
                }
                let sig = m
                    .identity
                    .as_ref()
                    .ok_or("Missing identity")?
                    .sign(&proof(reply, local, m.epoch, n));
                self.io
                    .as_mut()
                    .unwrap()
                    .send(id, &packet_for(Change::Prove(sig.as_ref().to_vec())))
                    .map_err(err)?;
                self.peers.insert(id, row);
                e.positions.insert(row, n);
                e.last_join = Instant::now();
                Ok(())
            }
            Change::Fetch(tick) if e.verified && (!self.host || self.peers.contains_key(&id)) => {
                let n = self.next.checked_sub(tick).ok_or("Invalid catch-up tick")? as usize;
                let bytes = m
                    .history
                    .get(m.history.len().checked_sub(n).ok_or("History exhausted")?)
                    .ok_or("Missing turn")?;
                self.io.as_mut().unwrap().send(id, bytes).map_err(err)
            }
            Change::CatchUp(t, mask)
                if !self.host
                    && e.verified
                    && mask & (1 << local) != 0
                    && mask & !e.electorate == 0
                    && majority(mask, e.electorate, m.owner)
                    && e.target.is_none()
                    && t >= self.next
                    && t - self.next <= turn::WINDOW =>
            {
                e.expected = mask;
                e.target = Some(t);
                self.progress()
            }
            Change::Confirm(n, stamp, digest) if self.host && e.target == Some(n) => {
                let row = *self.peers.get(&id).ok_or("Unregistered confirmation")?;
                self.confirm(row, stamp, digest)
            }
            Change::Resume(n) if !self.host && e.sent && self.done == n => self.resume(),
            _ => Err("Invalid host transfer".into()),
        }
    }
    pub(super) fn poll_transfer(&mut self, events: Vec<Event>) -> Result<()> {
        if self
            .migration
            .election
            .as_ref()
            .is_some_and(|e| e.started.elapsed() > Duration::from_secs(40))
        {
            return Err("LAN transfer timed out".into());
        }
        for event in events {
            match event {
                Event::Connected(id) if self.host => {
                    let Some(e) = &mut self.migration.election else {
                        self.io()?.disconnect(id);
                        continue;
                    };
                    let nonce = random()?;
                    e.challenges.insert(id, nonce);
                    e.last_join = Instant::now();
                    if self
                        .send(id, &packet_for(Change::Challenge(nonce)))
                        .is_err()
                    {
                        if let Some(e) = &mut self.migration.election {
                            e.challenges.remove(&id);
                        }
                        self.io()?.disconnect(id);
                    }
                }
                Event::Connected(_) => (),
                Event::Disconnected(id, why) => {
                    if !self.migration.active() {
                        self.drop_peer(id, why)?;
                        continue;
                    }
                    if !self.host {
                        return Err(why);
                    }
                    if let Some(e) = &mut self.migration.election {
                        e.challenges.remove(&id);
                        if let Some(row) = self.peers.remove(&id) {
                            if e.target.is_some() {
                                return Err(why);
                            }
                            e.positions.remove(&row);
                        }
                    }
                }
                Event::Message(id, b) => {
                    if let Err(error) = self.incoming(id, &b) {
                        if !self.host || self.peers.contains_key(&id) {
                            return Err(error);
                        }
                        self.io()?.disconnect(id);
                    }
                }
            }
        }
        if self.host
            && self
                .migration
                .election
                .as_ref()
                .is_some_and(|e| e.target.is_none())
        {
            self.progress()?;
        }
        Ok(())
    }
    pub(crate) fn needs_stamp(&self) -> bool {
        self.migration
            .election
            .as_ref()
            .is_some_and(|e| !e.sent && e.target == Some(self.done))
    }
    pub(crate) fn recovered(&mut self, stamp: u64) -> Result<()> {
        let digest = self.migration.digest;
        self.migration.election.as_mut().ok_or("No election")?.sent = true;
        if self.host {
            self.confirm(self.local(), stamp, digest)
        } else {
            self.send(HOST, &packet_for(Change::Confirm(self.done, stamp, digest)))
        }
    }
    fn confirm(&mut self, row: usize, stamp: u64, digest: [u8; 32]) -> Result<()> {
        let e = self.migration.election.as_mut().unwrap();
        if e.confirms.values().any(|v| *v != (stamp, digest))
            || e.confirms.insert(row, (stamp, digest)).is_some()
        {
            return Err("Inconsistent recovered battle".into());
        }
        if e.confirms.len() == e.expected.count_ones() as usize {
            self.broadcast(&packet_for(Change::Resume(self.done)))?;
            self.resume()?;
        }
        Ok(())
    }
    fn resume(&mut self) -> Result<()> {
        let e = self.migration.election.take().ok_or("No election")?;
        self.receipts.fill(self.done);
        if e.expected & !self.migration.members != 0 {
            return Err("Removed seat attempted to resume".into());
        }
        if self.host {
            for row in 0..ONLINE_INITIAL_SEATS {
                if (self.migration.members & !e.expected) & (1 << row) != 0 {
                    self.pending.drop_seat(row)
                }
            }
        }
        self.migration.members = e.expected;
        self.reset_meters();
        for order in std::mem::take(&mut self.outbox).pending() {
            self.enqueue(order)?;
        }
        Ok(())
    }
}
