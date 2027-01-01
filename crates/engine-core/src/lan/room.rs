//! Lobby transitions and the per-client turn barrier. Only the owner of a
//! connection can change its reserved row. No simulation runs on a socket thread.
use super::{
    Action, Player, Room, Seat, Server, View,
    transport::{self, Discovery, Event, HOST, PeerId, Transport},
    turn::{self, Input, Pending, Turn},
};
use crate::config::{Config, MAX_SPEED, RANDOM_COUNTRY, valid_rows};
use rera21_profiles::seats::{
    ONLINE_INITIAL_SEATS, ONLINE_MAX_SEATS, RANDOM_COLOR, SOLO_MAX_SEATS,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
    time::{Duration, Instant},
};

mod meters;
mod recovery;
use recovery::{Change, Contact, Migration};

type Result<T> = std::result::Result<T, String>;
const PROTOCOL: u32 = 3;
const CONTROL: u8 = 0;
const SUBMIT: u8 = 1;

#[derive(Serialize, Deserialize)]
enum Msg {
    Hello(u32, String, String, Option<String>, String),
    Snapshot(Box<Room>, u64),
    Ready(u64, bool),
    Edit(u64, Seat),
    Begin(u64, u32),
    LoadProgress(u8),
    LoadReport([u8; ONLINE_MAX_SEATS]),
    Loaded([u8; 32], u64, Contact),
    Go(BTreeMap<usize, Contact>),
    Change(Change),
    Error(String),
}
fn packet(m: Msg) -> Vec<u8> {
    let mut b = vec![CONTROL];
    serde_json::to_writer(&mut b, &m).expect("serializable control message");
    b
}
fn err(e: std::io::Error) -> String {
    e.to_string()
}
fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}
fn valid_map(s: &str) -> bool {
    label(s)
        && !s.contains(['/', '\\', ':'])
        && !s.starts_with('.')
        && s.rsplit_once('.').is_some_and(|(_, ext)| {
            ["map", "mpr", "yrm", "rmg"]
                .iter()
                .any(|valid| ext.eq_ignore_ascii_case(valid))
        })
}
fn human_cap(total: usize) -> usize {
    total.min(ONLINE_INITIAL_SEATS)
}
impl Room {
    fn verify(&self, profile: &str) -> bool {
        let n = self.capacity;
        if !(2..=SOLO_MAX_SEATS).contains(&n)
            || !valid_map(&self.map)
            || self.speed > MAX_SPEED
            || self.setup.credits > 1_000_000_000
            || self.setup.unit_count > 10_000
            || !valid_rows(&self.setup.rows, profile, n)
            || self.players.is_empty()
            || self.players.windows(2).any(|p| p[0].row >= p[1].row)
            || self.players.len() > human_cap(n)
            || self.local >= human_cap(n)
            || self.address.len() > 512
        {
            return false;
        }
        let mut mask = 0;
        for p in &self.players {
            if p.row >= human_cap(n)
                || mask & (1 << p.row) != 0
                || !label(&p.name)
                || self.setup.rows[p.row].cpu != 0
            {
                return false;
            }
            mask |= 1 << p.row;
        }
        if mask & 1 == 0 || mask & (1 << self.local) == 0 || mask != self.setup.lan_humans {
            return false;
        }
        let mut starts = [false; SOLO_MAX_SEATS + 1];
        let mut colors = [false; rera21_profiles::seats::COLOR_COUNT];
        for (i, s) in self.setup.rows.iter().enumerate() {
            if s.cpu == 0 && !self.human(i) {
                continue;
            }
            if i >= n
                || s.start as usize > n
                || (s.start != 0 && std::mem::replace(&mut starts[s.start as usize], true))
                || (s.color != RANDOM_COLOR
                    && std::mem::replace(&mut colors[s.color as usize], true))
            {
                return false;
            }
        }
        true
    }
    fn human(&self, row: usize) -> bool {
        row < ONLINE_INITIAL_SEATS && self.setup.lan_humans & (1 << row) != 0
    }
    fn cooperative(&self) -> bool {
        self.setup
            .rows
            .iter()
            .take(self.capacity)
            .enumerate()
            .all(|(i, s)| {
                if self.human(i) {
                    s.team == 1
                } else {
                    s.cpu > 0 && s.team == 2
                }
            })
    }
    fn coop(&mut self) {
        for i in 0..self.capacity {
            let human = self.human(i);
            let seat = &mut self.setup.rows[i];
            if human {
                seat.team = 1
            } else {
                if seat.cpu == 0 {
                    *seat = bot()
                }
                seat.team = 2;
            }
        }
    }
    fn join(&mut self, name: String) -> Option<usize> {
        let end = human_cap(self.capacity);
        let row = (1..end)
            .filter(|&i| !self.human(i))
            .min_by_key(|&i| self.setup.rows[i].cpu != 0)?;
        let coop = self.cooperative();
        let seat = &mut self.setup.rows[row];
        if seat.cpu == 0 {
            *seat = Seat {
                color: RANDOM_COLOR,
                country: RANDOM_COUNTRY,
                ..Default::default()
            }
        }
        seat.cpu = 0;
        if coop {
            seat.team = 1
        }
        self.players.push(Player {
            row,
            name,
            ready: false,
        });
        self.players.sort_unstable_by_key(|p| p.row);
        self.setup.lan_humans |= 1 << row;
        Some(row)
    }
}
fn bot() -> Seat {
    Seat {
        cpu: 2,
        team: 2,
        country: RANDOM_COUNTRY,
        color: RANDOM_COLOR,
        start: 0,
    }
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Lobby,
    Loading,
    Playing,
}

#[derive(Default)]
pub(crate) struct Link {
    pub(crate) view: View,
    pub(crate) dirty: bool,
    discovery: Option<Discovery>,
    found: BTreeMap<SocketAddr, (Instant, Server)>,
    io: Option<Transport>,
    peers: BTreeMap<PeerId, usize>,
    profile: String,
    mod_id: Option<String>,
    name: String,
    host: bool,
    revision: u64,
    phase: Phase,
    begin: Option<u32>,
    loaded: BTreeMap<usize, ([u8; 32], u64)>,
    // Display only, indexed by the original human seats even after local projection.
    progress: [u8; ONLINE_MAX_SEATS],
    report_pending: bool,
    pending: Pending,
    upload: turn::Stream,
    download: turn::Stream,
    outbox: turn::Outbox,
    migration: Migration,
    meters: meters::Meters,
    upstream: Option<SocketAddr>,
    queue: VecDeque<Turn>,
    next: u32,
    done: u32,
    receipts: [u32; ONLINE_MAX_SEATS],
    stamp: u64,
    waiting: Option<Instant>,
}
impl Link {
    pub(crate) fn playing(&self) -> bool {
        self.phase == Phase::Playing
    }
    pub(crate) fn active(&self) -> bool {
        self.phase != Phase::Lobby
    }
    pub(crate) fn local(&self) -> usize {
        self.view.room.as_ref().map_or(0, |r| r.local)
    }
    pub(crate) fn take_start(&mut self) -> Option<u32> {
        self.begin.take()
    }
    pub(crate) fn status(&mut self, s: String) {
        self.view.status = s;
        self.dirty = true
    }
    fn room(&self) -> Result<&Room> {
        self.view.room.as_ref().ok_or_else(|| "Room closed".into())
    }
    fn io(&mut self) -> Result<&mut Transport> {
        self.io.as_mut().ok_or_else(|| "Offline".into())
    }
    fn send(&mut self, peer: PeerId, bytes: &[u8]) -> Result<()> {
        self.io()?.send(peer, bytes).map_err(err)
    }
    fn broadcast(&mut self, bytes: &[u8]) -> Result<()> {
        let Some(io) = self.io.as_mut() else {
            return Err("Offline".into());
        };
        // Once a turn is sealed, deliver that exact frame to all survivors.
        // Any disconnect is an input for the next turn, including send races.
        let mut failed = Vec::new();
        for &peer in self.peers.keys() {
            if let Err(error) = io.send(peer, bytes) {
                if self.phase != Phase::Playing {
                    return Err(err(error));
                }
                failed.push(peer);
            }
        }
        for peer in failed {
            self.io()?.disconnect(peer);
            self.drop_peer(peer, String::new())?;
        }
        Ok(())
    }
    fn browse(&mut self) {
        *self = Self {
            profile: std::mem::take(&mut self.profile),
            dirty: true,
            ..Default::default()
        };
        match Discovery::new() {
            Ok(d) => self.discovery = Some(d),
            Err(e) => self.status(err(e)),
        }
    }
    pub(crate) fn fail(&mut self, reason: String) {
        if self.host {
            let _ = self.broadcast(&packet(Msg::Error(reason.clone())));
        }
        self.browse();
        self.status(reason);
    }
    fn refresh(&mut self, mut reset: bool) -> Result<()> {
        // A write can race a close after poll(). Only evict the failed
        // recipient, then publish a new revision to the remaining peers.
        while let Some(id) = self.publish(reset)? {
            self.io()?.disconnect(id);
            self.drop_peer(id, String::new())?;
            reset = true;
        }
        Ok(())
    }
    fn publish(&mut self, reset: bool) -> Result<Option<PeerId>> {
        let room = self.view.room.as_mut().ok_or("Room closed")?;
        if !room.verify(&self.profile) {
            return Err("Invalid room settings".into());
        }
        if reset {
            self.revision += 1;
            for p in &mut room.players {
                p.ready = p.row == 0
            }
        }
        self.dirty = true;
        let advert = Server {
            address: String::new(),
            name: room.players[0].name.clone(),
            map: room.map.clone(),
            players: room.players.len(),
            capacity: human_cap(room.capacity),
        };
        let io = self.io.as_mut().ok_or("Offline")?;
        io.advertise(&serde_json::to_vec(&(PROTOCOL, &self.profile, advert)).unwrap());
        for (&id, &row) in &self.peers {
            let mut snapshot = room.clone();
            snapshot.local = row;
            if io
                .send(
                    id,
                    &packet(Msg::Snapshot(Box::new(snapshot), self.revision)),
                )
                .is_err()
            {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
    pub(crate) fn action(
        &mut self,
        a: Action,
        cfg: &Config,
        capacity: usize,
        name: &str,
    ) -> Result<()> {
        if matches!(a, Action::Leave | Action::Browse) {
            self.profile.clone_from(&cfg.profile);
            self.browse();
            return Ok(());
        }
        if matches!(a, Action::Close) {
            *self = Self::default();
            return Ok(());
        }
        if self.active() {
            return Ok(());
        }
        self.dirty = true;
        self.view.status.clear();
        if matches!(a, Action::Host(_) | Action::Join(..)) {
            self.discovery = None;
            self.name = if label(name) {
                name.to_owned()
            } else {
                "Player".into()
            };
            self.profile.clone_from(&cfg.profile);
            self.mod_id.clone_from(&cfg.mod_id);
        }
        match a {
            Action::Host(pw) => {
                if pw.len() > 64 {
                    return Err("Password exceeds 64 bytes".into());
                }
                let io = Transport::host(transport::PORT, &pw).map_err(err)?;
                let addresses = transport::local_ips(io.port())
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("  ");
                self.host = true;
                self.io = Some(io);
                let mut setup = cfg.setup.clone();
                setup.lan_humans = 1;
                self.view.room = Some(Room {
                    local: 0,
                    players: vec![Player {
                        row: 0,
                        name: self.name.clone(),
                        ready: true,
                    }],
                    map: cfg.map.clone(),
                    setup,
                    speed: cfg.speed,
                    capacity,
                    address: addresses,
                });
                if let Err(error) = self.refresh(true) {
                    self.browse();
                    return Err(error);
                }
                Ok(())
            }
            Action::Join(addr, pw) => {
                if pw.len() > 64 {
                    return Err("Password exceeds 64 bytes".into());
                }
                let remote = transport::parse_address(&addr).map_err(err)?;
                self.upstream = Some(remote);
                self.io = Some(Transport::join(remote, &pw).map_err(err)?);
                self.view.busy = true;
                self.waiting = Some(Instant::now());
                Ok(())
            }
            Action::Ready(flag) if !self.host => {
                self.send(HOST, &packet(Msg::Ready(self.revision, flag)))
            }
            Action::ChangeSeat(s) if !self.host => {
                self.send(HOST, &packet(Msg::Edit(self.revision, s)))
            }
            Action::Configure | Action::Coop if self.host => {
                let mut room = self.room()?.clone();
                if matches!(a, Action::Coop) {
                    room.coop()
                } else {
                    room.map.clone_from(&cfg.map);
                    room.speed = cfg.speed;
                    room.capacity = capacity;
                    let mask = room.setup.lan_humans;
                    room.setup = cfg.setup.clone();
                    room.setup.lan_humans = mask;
                }
                if !room.verify(&self.profile) {
                    return Err("Invalid or duplicate starting position or color".into());
                }
                self.view.room = Some(room);
                self.refresh(true)
            }
            Action::Start if self.host => {
                let r = self.room()?;
                if r.players.len() < 2 || !r.players.iter().all(|p| p.ready) {
                    return Ok(());
                }
                let team = r.setup.rows[0].team;
                if team != 0
                    && !r
                        .setup
                        .rows
                        .iter()
                        .enumerate()
                        .any(|(i, seat)| r.setup.occupied(i) && seat.team != team)
                {
                    return Err("请至少设置一个对手。 / Choose an opposing team.".into());
                }
                let seed = r
                    .setup
                    .seed
                    .unwrap_or_else(rera21_match::battle::fresh_skirmish_seed);
                if let Err(error) = self.broadcast(&packet(Msg::Begin(self.revision, seed))) {
                    // A subset of clients may already be loading. End this
                    // session rather than reusing its revision or seed.
                    self.browse();
                    return Err(error);
                }
                self.io()?.advertise(&[]);
                self.begin(seed);
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub(crate) fn local_loaded(&self) -> bool {
        self.loaded.contains_key(&self.local())
    }
    pub(crate) fn load_progress(&self) -> &[u8] {
        &self.progress
    }
    // The connection identifies the row. Only a verified Loaded message can
    // finish it. Reports do not extend the deadline or advance the simulation.
    fn stage(&mut self, row: usize, percent: u8) -> Result<bool> {
        if self.phase != Phase::Loading || percent >= 100 {
            return Err("Invalid loading stage".into());
        }
        if self.progress[row] >= percent {
            return Ok(false);
        }
        self.progress[row] = percent;
        self.report_pending |= self.host;
        Ok(true)
    }
    pub(crate) fn report_progress(&mut self, percent: u8) -> Result<()> {
        if self.stage(self.local(), percent)? && !self.host {
            self.send(HOST, &packet(Msg::LoadProgress(percent)))?;
        }
        Ok(())
    }
    fn receive_progress(&mut self, report: [u8; ONLINE_MAX_SEATS]) -> Result<()> {
        let humans = self.room()?.setup.lan_humans;
        let local = self.local();
        for (row, value) in report.into_iter().enumerate() {
            if value > 100 || (value != 0 && humans & (1 << row) == 0) {
                return Err("Invalid loading report".into());
            }
            // Our last upload may still be in flight.
            if row != local {
                self.progress[row] = self.progress[row].max(value);
            }
        }
        Ok(())
    }
    fn begin(&mut self, seed: u32) {
        self.progress.fill(0);
        self.report_pending = false;
        self.loaded.clear();
        self.phase = Phase::Loading;
        self.view.busy = true;
        self.begin = Some(seed);
        self.waiting = Some(Instant::now());
    }
    fn host_control(&mut self, id: PeerId, m: Msg) -> Result<()> {
        if let Msg::Hello(version, build, profile, mod_id, name) = m {
            if self.active()
                || self.peers.contains_key(&id)
                || !label(&name)
                || version != PROTOCOL
                || build != crate::BUILD_LABEL
                || profile != self.profile
                || mod_id != self.mod_id
            {
                let _ = self.send(
                    id,
                    &packet(Msg::Error(
                        "Game build, profile, MOD or protocol mismatch".into(),
                    )),
                );
                self.io()?.disconnect(id);
                return Ok(());
            }
            let Some(row) = self.view.room.as_mut().and_then(|r| r.join(name)) else {
                let _ = self.send(id, &packet(Msg::Error("Room full".into())));
                self.io()?.disconnect(id);
                return Ok(());
            };
            self.peers.insert(id, row);
            return self.refresh(true);
        }
        let row = *self.peers.get(&id).ok_or("Not a member")?;
        match m {
            Msg::LoadProgress(percent) => self.stage(row, percent).map(|_| ()),
            Msg::Loaded(hash, stamp, contact)
                if self.phase == Phase::Loading && !self.loaded.contains_key(&row) =>
            {
                let addr = self.io()?.peer_addr(id).ok_or("Missing player endpoint")?;
                self.migration.insert(row, contact, addr)?;
                self.record_load(row, hash, stamp)
            }
            Msg::Ready(rev, flag) if !self.active() && rev == self.revision => {
                if let Some(p) = self
                    .view
                    .room
                    .as_mut()
                    .and_then(|r| r.players.iter_mut().find(|p| p.row == row))
                {
                    p.ready = flag
                }
                self.refresh(false)
            }
            Msg::Edit(rev, s) if !self.active() && rev == self.revision => {
                let mut r = self.room()?.clone();
                if !r.players.iter().any(|p| p.row == row && p.ready) {
                    r.setup.rows[row] = s;
                    if r.verify(&self.profile) {
                        self.view.room = Some(r);
                        return self.refresh(true);
                    }
                }
                self.refresh(false)
            }
            Msg::Edit(..) | Msg::Ready(..) => Ok(()),
            _ => Err("Unexpected LAN message".into()),
        }
    }
    fn guest_control(&mut self, m: Msg) -> Result<()> {
        match m {
            Msg::Snapshot(r, rev)
                if !self.active()
                    && rev >= self.revision
                    && r.local != 0
                    && self
                        .view
                        .room
                        .as_ref()
                        .is_none_or(|prev| prev.local == r.local)
                    && r.verify(&self.profile) =>
            {
                self.view.room = Some(*r);
                self.revision = rev;
                self.view.busy = false;
                self.waiting = None;
                self.dirty = true;
                Ok(())
            }
            Msg::Begin(rev, seed)
                if !self.active()
                    && self.room().is_ok()
                    && rev == self.revision
                    && self.room()?.players.iter().all(|p| p.ready) =>
            {
                self.begin(seed);
                Ok(())
            }
            Msg::LoadReport(report) if self.phase == Phase::Loading => {
                self.receive_progress(report)
            }
            Msg::Go(roster) if self.phase == Phase::Loading && self.local_loaded() => {
                self.migration.accept_roster(
                    roster,
                    self.room()?.setup.lan_humans,
                    self.local(),
                )?;
                self.play()
            }
            Msg::Error(reason) => Err(reason.chars().take(160).collect()),
            _ => Err("Unexpected LAN message".into()),
        }
    }
    pub(crate) fn loaded(&mut self, hash: [u8; 32], stamp: u64) -> Result<()> {
        self.record_load(self.local(), hash, stamp)?;
        if !self.host {
            let contact = self.migration.listen()?;
            self.send(HOST, &packet(Msg::Loaded(hash, stamp, contact)))?
        }
        Ok(())
    }
    fn record_load(&mut self, row: usize, hash: [u8; 32], stamp: u64) -> Result<()> {
        if self.loaded.values().any(|x| x != &(hash, stamp)) {
            return Err("Map, rules or opening state mismatch".into());
        }
        self.loaded.insert(row, (hash, stamp));
        self.progress[row] = 100;
        self.report_pending |= self.host;
        if self.host && self.loaded.len() == self.peers.len() + 1 {
            self.broadcast(&packet(Msg::Go(self.migration.roster())))?;
            self.play()?;
        }
        Ok(())
    }
    fn play(&mut self) -> Result<()> {
        self.io()?.set_playing(true);
        self.phase = Phase::Playing;
        // Go is the final report, including the last player to finish.
        self.report_pending = false;
        for player in &self.view.room.as_ref().ok_or("Room closed")?.players {
            self.progress[player.row] = 100;
        }
        self.waiting = None;
        self.migration.members = self.room()?.setup.lan_humans;
        self.reset_meters();
        Ok(())
    }
    fn accept_turn(&mut self, full: Vec<u8>) -> Result<()> {
        if self.queue.len() >= turn::WINDOW as usize {
            return Err("LAN window exceeded".into());
        }
        let commands =
            turn::decode(&full, self.next, self.room()?.setup.lan_humans).ok_or("Invalid turn")?;
        self.outbox.confirm(self.local(), &full)?;
        self.migration.remember(full, &commands);
        self.next += 1;
        self.queue.push_back(commands);
        Ok(())
    }
    fn incoming(&mut self, id: PeerId, b: &[u8]) -> Result<()> {
        if !self.host && self.playing() {
            self.meters.last_owner = Some(Instant::now())
        }
        match b.split_first() {
            Some((&CONTROL, body)) if body.len() <= 32768 => {
                let m = serde_json::from_slice(body).map_err(|_| "Invalid LAN message")?;
                if let Msg::Change(change) = m {
                    self.change(id, change)
                } else if self.host {
                    self.host_control(id, m)
                } else {
                    self.guest_control(m)
                }
            }
            Some((&turn::COMMIT, _)) if self.migration.active() => self.receive_tail(id, b),
            _ if self.migration.active() => Err("Unsealed migration packet".into()),
            Some((&meters::PING, data)) if !self.host && self.playing() && data.len() == 4 => {
                let mut pong = [meters::PONG; 5];
                pong[1..].copy_from_slice(data);
                self.send_to_host(&pong)
            }
            Some((&meters::PONG, data)) if self.host && self.playing() && data.len() == 4 => {
                self.probe_reply(id, data)
            }
            Some((&meters::REPORT, data)) if !self.host && self.playing() => self.read_report(data),
            Some((&SUBMIT, body)) if self.host && self.playing() => {
                let row = *self.peers.get(&id).ok_or("Not a member")?;
                let full = self.upload.order(row, body, false).ok_or("Bad selection")?;
                self.pending.push(row, full.into_owned())
            }
            Some((&turn::COMMIT, _))
                if !self.host && self.playing() && self.queue.len() < turn::WINDOW as usize =>
            {
                let full = self.download.frame(b, false).ok_or("Bad turn encoding")?;
                self.accept_turn(full.into_owned())
            }
            Some((&turn::RECEIPT, body)) if self.host && self.playing() && body.len() == 12 => {
                let row = *self.peers.get(&id).ok_or("Not a member")?;
                let tick = u32::from_le_bytes(body[..4].try_into().unwrap());
                let stamp = u64::from_le_bytes(body[4..].try_into().unwrap());
                if tick != self.receipts[row] + 1 || tick > self.done {
                    return Err("Unexpected turn receipt".into());
                }
                if tick.is_multiple_of(turn::CHECK) && stamp != self.stamp {
                    return Err(format!("State mismatch at turn {tick}"));
                }
                self.receipts[row] = tick;
                Ok(())
            }
            _ => Err("Unexpected LAN frame".into()),
        }
    }
    fn drop_peer(&mut self, id: PeerId, why: String) -> Result<()> {
        if !self.host {
            if self.playing() {
                return self.transfer(self.migration.offered());
            }
            return Err(why);
        }
        if let Some(row) = self.peers.remove(&id) {
            if self.playing() {
                self.pending.drop_seat(row);
                return Ok(());
            }
            if self.active() {
                return Err(format!("Player {} disconnected: {why}", row + 1));
            }
            if let Some(r) = self.view.room.as_mut() {
                let coop = r.cooperative();
                r.players.retain(|p| p.row != row);
                r.setup.lan_humans &= !(1 << row);
                r.setup.rows[row] = if coop { bot() } else { Seat::default() };
            }
        }
        Ok(())
    }
    pub(crate) fn poll(&mut self) -> Result<()> {
        if let Some(d) = &mut self.discovery {
            let now = Instant::now();
            for (addr, msg) in d.poll() {
                if let Ok((PROTOCOL, profile, mut server)) =
                    serde_json::from_slice::<(u32, String, Server)>(&msg)
                    && (self.profile.is_empty() || self.profile == profile)
                    && label(&server.name)
                    && valid_map(&server.map)
                    && (2..=ONLINE_INITIAL_SEATS).contains(&server.capacity)
                    && server.players <= server.capacity
                    && (self.found.len() < 128 || self.found.contains_key(&addr))
                {
                    server.address = addr.to_string();
                    self.dirty |= self.found.get(&addr).is_none_or(|(_, s)| s != &server);
                    self.found.insert(addr, (now, server));
                }
            }
            self.found
                .retain(|_, (t, _)| now.duration_since(*t) < Duration::from_secs(4));
            self.dirty |= self.found.len() != self.view.servers.len();
            if self.dirty {
                self.view.servers = self.found.values().map(|(_, s)| s.clone()).collect()
            }
        }
        if self.waiting.is_some_and(|t| {
            t.elapsed() > Duration::from_secs(if self.view.room.is_none() { 15 } else { 120 })
        }) {
            return Err("LAN timeout".into());
        }
        let Some(io) = &mut self.io else {
            return Ok(());
        };
        let mut events = io.poll();
        if self.migration.active() {
            return self.poll_transfer(events);
        }
        // poll has already retired disconnected sockets. Remove *all* their rows
        // before publishing any lobby edits from this same batch.
        if self.host && events.iter().any(|e| matches!(e, Event::Disconnected(..))) {
            let old = self.peers.len();
            let mut gone = Vec::new();
            for event in &events {
                if let Event::Disconnected(id, why) = event {
                    self.drop_peer(*id, why.clone())?;
                    gone.push(*id);
                }
            }
            events.retain(|e| {
                !gone.contains(match e {
                    Event::Connected(id) | Event::Message(id, _) | Event::Disconnected(id, _) => id,
                })
            });
            if self.peers.len() != old && !self.active() {
                self.refresh(true)?;
            }
        }
        if self.host && self.playing() {
            self.require_majority()?;
        }
        for event in events {
            match event {
                Event::Connected(id) if self.host => {
                    if self.active() {
                        self.io()?.disconnect(id)
                    }
                }
                Event::Connected(_) => self.send(
                    HOST,
                    &packet(Msg::Hello(
                        PROTOCOL,
                        crate::BUILD_LABEL.to_owned(),
                        self.profile.clone(),
                        self.mod_id.clone(),
                        self.name.clone(),
                    )),
                )?,
                Event::Disconnected(id, why) => self.drop_peer(id, why)?,
                Event::Message(id, b) => {
                    if let Err(e) = self.incoming(id, &b) {
                        if !self.host
                            || (self.active()
                                && self.peers.contains_key(&id)
                                && !(self.playing() && b.first() == Some(&SUBMIT)))
                        {
                            return Err(e);
                        }
                        self.io()?.disconnect(id);
                        self.drop_peer(id, e)?;
                        if !self.active() {
                            self.refresh(true)?;
                        }
                    }
                }
            }
            // A planned handoff replaces the connection. Ignore any terminal
            // event for the former socket left in the same polling batch.
            if self.migration.active() {
                break;
            }
        }
        // Coalesce all stage changes received in one poll, including our own.
        if std::mem::take(&mut self.report_pending) {
            self.broadcast(&packet(Msg::LoadReport(self.progress)))?;
        }
        if self.playing() && !self.migration.active() {
            self.check_offer()?;
            if !self.migration.active() {
                self.watch_battle()?
            }
        }
        Ok(())
    }
    fn send_to_host(&mut self, b: &[u8]) -> Result<()> {
        match self.io()?.send(HOST, b) {
            Ok(()) => Ok(()),
            // The receive queue drains before the disconnect notification.
            // Preserve in-flight orders until the recovery barrier completes.
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(()),
            Err(e) => Err(err(e)),
        }
    }
    pub(crate) fn submit(&mut self, input: &Input) -> Result<()> {
        if !self.playing() {
            return Err("Waiting for players".into());
        }
        let b = input.pack().ok_or("Order cannot be encoded")?;
        self.enqueue(b)
    }
    fn enqueue(&mut self, b: Vec<u8>) -> Result<()> {
        let row = self.local();
        self.outbox.check(b.len())?;
        if !self.migration.active() {
            if self.host {
                self.pending.push(row, b.clone())?;
            } else {
                let packed = self.upload.order(row, &b, true).ok_or("Invalid command")?;
                let mut msg = Vec::with_capacity(packed.len() + 1);
                msg.push(SUBMIT);
                msg.extend_from_slice(&packed);
                if let Err(e) = self.send_to_host(&msg) {
                    self.upload = turn::Stream::default();
                    return Err(e);
                }
            }
        }
        self.outbox.sent(b);
        Ok(())
    }
    // Check against the membership from before this turn. Losing the last
    // connection must not allow a former host to seal itself a smaller quorum.
    fn require_majority(&self) -> Result<()> {
        if (self.peers.len() + 1) * 2 <= self.migration.members.count_ones() as usize {
            return Err("Lost LAN majority".into());
        }
        Ok(())
    }
    pub(crate) fn turn(&mut self) -> Result<Option<Turn>> {
        if !self.playing() {
            return Ok(None);
        }
        if !self.host || self.migration.active() {
            return Ok(self.queue.pop_front());
        }
        if self.migration.offered() {
            return Ok(None);
        }
        self.require_majority()?;
        let lag = self
            .peers
            .values()
            .map(|&i| self.done - self.receipts[i])
            .max()
            .unwrap_or(0);
        if self.over_budget() || (self.done.is_multiple_of(turn::CHECK) && lag > 0) {
            self.waiting.get_or_insert_with(Instant::now);
            return Ok(None);
        }
        self.waiting = None;
        let b = self.pending.seal(self.done);
        let cmd =
            turn::decode(&b, self.done, self.room()?.setup.lan_humans).ok_or("Invalid command")?;
        self.outbox.confirm(self.local(), &b)?;
        let wire = self
            .download
            .frame(&b, true)
            .ok_or("Invalid sealed orders")?;
        self.broadcast(&wire)?;
        self.require_majority()?;
        self.migration.remember(b, &cmd);
        self.next += 1;
        Ok(Some(cmd))
    }
    pub(crate) fn checkpoint(&self) -> bool {
        (self.done + 1).is_multiple_of(turn::CHECK)
    }
    pub(crate) fn finish(&mut self, stamp: u64) -> Result<()> {
        self.done += 1;
        if self.host || self.migration.active() {
            self.stamp = stamp;
            return Ok(());
        }
        let mut b = [turn::RECEIPT; 13];
        b[1..5].copy_from_slice(&self.done.to_le_bytes());
        b[5..].copy_from_slice(&stamp.to_le_bytes());
        self.send_to_host(&b)
    }
}

#[cfg(test)]
mod tests;
