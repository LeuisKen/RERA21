//! TCP orders within a seat, then the room owner seals the next turn in row
//! order. A turn number counts simulation steps, never presentation frames.
use rera21_match::{
    battle::{PlannedOrder, Request},
    lan_order,
};
use rera21_profiles::seats::ONLINE_MAX_SEATS;
use std::collections::VecDeque;

pub(crate) enum Input {
    Order(Request),
    Plan(Vec<PlannedOrder>),
    Cheer,
    Drop,
    Resign,
}
pub(super) type Turn = Vec<(usize, Input)>;
const COMMAND: u8 = 1;
const PLAN: u8 = 2;
const RESIGN: u8 = 3;
const CHEER: u8 = 4;
const DROP: u8 = 5;
pub(super) const COMMIT: u8 = 4;
pub(super) const RECEIPT: u8 = 5;
pub(super) const WINDOW: u32 = 16;
pub(super) const CHECK: u32 = 32;
const FRAME: usize = 256 * 1024;
const MAX_ORDER: usize = FRAME / 4;
const MAX_COUNT: usize = 256;
impl Input {
    pub(crate) fn pack(&self) -> Option<Vec<u8>> {
        let (key, mut bytes) = match self {
            Self::Order(r) => (COMMAND, lan_order::encode(r)?),
            Self::Plan(p) => {
                if p.is_empty() || p.len() > MAX_COUNT {
                    return None;
                }
                (PLAN, serde_json::to_vec(p).ok()?)
            }
            Self::Resign => (RESIGN, Vec::new()),
            Self::Cheer => (CHEER, Vec::new()),
            Self::Drop => return None,
        };
        bytes.push(key);
        (bytes.len() <= MAX_ORDER).then_some(bytes)
    }
    fn unpack(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_ORDER {
            return None;
        }
        let (&key, b) = bytes.split_last()?;
        Some(match key {
            COMMAND => Self::Order(lan_order::decode(b)?),
            PLAN => {
                let steps: Vec<PlannedOrder> = serde_json::from_slice(b).ok()?;
                if steps.is_empty() || steps.len() > MAX_COUNT {
                    return None;
                }
                Self::Plan(steps)
            }
            RESIGN if b.is_empty() => Self::Resign,
            CHEER if b.is_empty() => Self::Cheer,
            DROP if b.is_empty() => Self::Drop,
            _ => return None,
        })
    }
}
#[derive(Default)]
pub(super) struct Pending {
    rows: [VecDeque<Vec<u8>>; ONLINE_MAX_SEATS],
    size: usize,
    bytes: [usize; ONLINE_MAX_SEATS],
    first: usize,
}
impl Pending {
    pub(super) fn drop_seat(&mut self, row: usize) {
        let q = &mut self.rows[row];
        self.size -= self.bytes[row];
        self.bytes[row] = 1;
        q.clear();
        q.push_back(vec![DROP]);
        self.size += 1;
    }
    pub(super) fn push(&mut self, row: usize, data: Vec<u8>) -> Result<(), String> {
        let q = &mut self.rows[row];
        if q.len() >= MAX_COUNT
            || self.bytes[row] + data.len() > FRAME * 4
            || matches!(Input::unpack(&data), None | Some(Input::Drop))
        {
            return Err("Invalid or excessive LAN orders".into());
        }
        self.size += data.len();
        self.bytes[row] += data.len();
        q.push_back(data);
        Ok(())
    }
    pub(super) fn seal(&mut self, tick: u32) -> Vec<u8> {
        let mut buf = vec![COMMIT];
        buf.extend(tick.to_le_bytes());
        let mut batch = Vec::new();
        let mut size = buf.len();
        // Round-robin admission prevents a very large formation starving later seats.
        while self.size > 0 {
            let mut full = false;
            for i in 0..self.rows.len() {
                let row = (i + self.first) % self.rows.len();
                let q = &mut self.rows[row];
                let Some(next) = q.front() else { continue };
                if size + next.len() + 5 > FRAME || batch.len() >= MAX_COUNT {
                    self.first = row;
                    full = true;
                    break;
                }
                self.size -= next.len();
                self.bytes[row] -= next.len();
                size += next.len() + 5;
                batch.push((row, q.pop_front().unwrap()));
            }
            if full {
                break;
            }
        }
        batch.sort_by_key(|(row, _)| *row);
        for (row, b) in batch {
            buf.push(row as u8);
            buf.extend((b.len() as u32).to_le_bytes());
            buf.extend(b);
        }
        buf
    }
}
pub(super) fn decode(mut body: &[u8], tick: u32, mask: u32) -> Option<Turn> {
    if body.len() > FRAME || body.first() != Some(&COMMIT) || body.get(1..5)? != tick.to_le_bytes()
    {
        return None;
    }
    body = &body[5..];
    let mut out = Vec::new();
    let mut prev = 0;
    while !body.is_empty() {
        let row = usize::from(body[0]);
        if row < prev || row >= ONLINE_MAX_SEATS || mask & (1 << row) == 0 || out.len() >= MAX_COUNT
        {
            return None;
        }
        prev = row;
        let len = u32::from_le_bytes(body.get(1..5)?.try_into().ok()?) as usize;
        body = &body[5..];
        out.push((row, Input::unpack(body.get(..len)?)?));
        body = &body[len..];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turns_preserve_in_seat_order_and_reject_spoofed_departures() {
        let mut p = Pending::default();
        assert!(p.push(1, vec![DROP]).is_err());
        assert!(Input::Plan(Vec::new()).pack().is_none());
        p.push(1, Input::Cheer.pack().unwrap()).unwrap();
        p.push(0, Input::Resign.pack().unwrap()).unwrap();
        p.push(1, Input::Resign.pack().unwrap()).unwrap();
        let bytes = p.seal(88);
        assert!(decode(&bytes, 87, 3).is_none());
        assert!(decode(&bytes, 88, 1).is_none());
        assert!(decode(&bytes[..bytes.len() - 1], 88, 3).is_none());
        assert!(matches!(
            &decode(&bytes, 88, 3).unwrap()[..],
            [(0, Input::Resign), (1, Input::Cheer), (1, Input::Resign)]
        ));
    }
}

mod wire;
pub(super) use wire::{Outbox, Stream};
