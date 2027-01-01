//! Timing never enters a sealed turn. RTT includes the two game-thread
//! dispatches, the same delay that determines the outstanding-turn budget.
use super::*;
use crate::lan::{Monitor, NetRow, pacing::Pacer};

#[derive(Default)]
struct Sample {
    pace: Pacer,
    probe: Option<(u32, Instant)>,
    totals: (u64, u64),
}

#[derive(Default)]
pub(super) struct Meters {
    samples: [Sample; ONLINE_MAX_SEATS],
    previous: Option<(Instant, u32)>,
    pub(super) last_owner: Option<Instant>,
    period: u32,
    sequence: u32,
    pub(super) display: Monitor,
}

const INTERVAL: Duration = Duration::from_millis(500);
pub(super) const PING: u8 = 6;
pub(super) const PONG: u8 = 7;
pub(super) const REPORT: u8 = 8;

impl Link {
    pub(crate) fn monitor(&self) -> Option<&Monitor> {
        self.playing().then_some(&self.meters.display)
    }
    pub(super) fn reset_meters(&mut self) {
        let mut meters = Meters {
            last_owner: Some(Instant::now()),
            ..Default::default()
        };
        let row = self.local();
        meters.display.host = self.migration.owner;
        meters.display.local = row;
        meters.display.window = Pacer::default().window();
        if let Some(room) = &self.view.room {
            for p in &room.players {
                if self.migration.members & (1 << p.row) != 0 {
                    meters.display.rows.push(NetRow {
                        row: p.row,
                        name: p.name.clone(),
                        rtt_ms: 0,
                        lag: 0,
                        tx_bps: 0,
                        rx_bps: 0,
                    });
                }
            }
        }
        self.meters = meters;
    }
    pub(super) fn probe_reply(&mut self, id: PeerId, data: &[u8]) -> Result<()> {
        let row = *self.peers.get(&id).ok_or("Unregistered probe")?;
        let sample = &mut self.meters.samples[row];
        if let Some((seq, since)) = sample.probe
            && data == seq.to_le_bytes()
        {
            sample.probe = None;
            sample.pace.observe(
                since.elapsed().as_millis().min(60_000) as u32,
                self.meters.period,
            );
        }
        Ok(())
    }
    // TCP keepalives run independently. Require the other game loop to be
    // responding too, including when sealing waits at a checkpoint.
    pub(super) fn watch_battle(&mut self) -> Result<()> {
        const LIMIT: Duration = Duration::from_secs(20);
        if self.host {
            let mut silent = Vec::new();
            for (&id, &row) in &self.peers {
                if self.meters.samples[row]
                    .probe
                    .is_some_and(|(_, sent)| sent.elapsed() > LIMIT)
                {
                    silent.push(id)
                }
            }
            for id in silent {
                self.io()?.disconnect(id);
                self.drop_peer(id, "No game response".into())?;
            }
            self.observe_network()
        } else if self
            .meters
            .last_owner
            .is_some_and(|sent| sent.elapsed() > LIMIT)
        {
            self.transfer(self.migration.offered())
        } else {
            Ok(())
        }
    }
    fn observe_network(&mut self) -> Result<()> {
        let now = Instant::now();
        let m = &mut self.meters;
        let (elapsed, ticks) = match m.previous {
            Some((then, tick)) => (now.duration_since(then), self.done.saturating_sub(tick)),
            None => (INTERVAL, 0),
        };
        if elapsed < INTERVAL {
            return Ok(());
        }
        m.previous = Some((now, self.done));
        let ms = elapsed.as_millis().clamp(1, 60_000) as u32;
        if ticks > 0 {
            m.period = ms.div_ceil(ticks)
        } else if m.period == 0 {
            m.period = 33
        }
        m.sequence = m.sequence.wrapping_add(1);
        let io = self.io.as_ref().ok_or("Missing LAN link")?;
        let mut total = (0, 0);
        let mut window = 2;
        m.display
            .rows
            .retain(|p| p.row == m.display.host || self.peers.values().any(|&row| row == p.row));
        for (&id, &row) in &self.peers {
            let sample = &mut m.samples[row];
            let (tx, rx) = io.traffic(id);
            let rate = |a: u64, b: u64| a.saturating_sub(b).saturating_mul(1000) / u64::from(ms);
            let Some(p) = m.display.rows.iter_mut().find(|p| p.row == row) else {
                continue;
            };
            p.tx_bps = rate(rx, sample.totals.1);
            p.rx_bps = rate(tx, sample.totals.0);
            sample.totals = (tx, rx);
            total.0 += p.rx_bps;
            total.1 += p.tx_bps;
            p.lag = self.done.saturating_sub(self.receipts[row]);
            p.rtt_ms = sample.pace.rtt_ms();
            window = window.max(sample.pace.window());
            if sample.probe.is_none() {
                sample.probe = Some((m.sequence, now))
            }
        }
        if let Some(p) = m.display.rows.iter_mut().find(|p| p.row == m.display.host) {
            (p.tx_bps, p.rx_bps) = total;
        }
        m.display.window = window;
        let mut buf = vec![REPORT, window as u8];
        for p in &m.display.rows {
            buf.push(p.row as u8);
            buf.extend((p.rtt_ms as u16).to_le_bytes());
            buf.push(p.lag as u8);
            for rate in [p.tx_bps, p.rx_bps] {
                buf.extend((rate.min(u32::MAX.into()) as u32).to_le_bytes());
            }
        }
        let mut ping = [PING; 5];
        ping[1..].copy_from_slice(&m.sequence.to_le_bytes());
        self.broadcast(&ping)?;
        self.broadcast(&buf)
    }
    pub(super) fn read_report(&mut self, body: &[u8]) -> Result<()> {
        let Some((&window, rows)) = body.split_first() else {
            return Err("Empty telemetry".into());
        };
        let (rows, trailing) = rows.as_chunks::<12>();
        if !(2..=turn::WINDOW as u8).contains(&window)
            || !trailing.is_empty()
            || rows.len() > ONLINE_MAX_SEATS
        {
            return Err("Bad telemetry".into());
        }
        let m = &mut self.meters.display;
        m.window = window.into();
        let mut seen = 0u32;
        for r in rows {
            let p = m
                .rows
                .iter_mut()
                .find(|p| p.row == usize::from(r[0]))
                .ok_or("Unknown statistic")?;
            if seen & (1 << p.row) != 0 {
                return Err("Duplicate statistic".into());
            }
            seen |= 1 << p.row;
            p.rtt_ms = u16::from_le_bytes([r[1], r[2]]).into();
            p.lag = r[3].into();
            p.tx_bps = u32::from_le_bytes(r[4..8].try_into().unwrap()).into();
            p.rx_bps = u32::from_le_bytes(r[8..12].try_into().unwrap()).into();
        }
        m.rows.retain(|p| seen & (1 << p.row) != 0);
        Ok(())
    }
}
impl Link {
    pub(super) fn over_budget(&self) -> bool {
        self.peers.values().any(|&row| {
            self.done.saturating_sub(self.receipts[row]) >= self.meters.samples[row].pace.window()
        })
    }
}
