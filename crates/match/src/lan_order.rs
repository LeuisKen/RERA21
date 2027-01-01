//! Compact LAN order codec for [`crate::battle::Request`].
//!
//! Covers player battle ops only. `Start` / `Step` / `State` are rejected: the
//! host owns session lifetime and the step clock; peers must not attribute them.
//! Selection order, duplicates, and the full `u32` id range are preserved.
//! Id lists use stateless delta+varint compression when that shrinks the
//! payload; otherwise the original raw `u32` list is kept. Formation reuse
//! across orders is left to the caller.

use crate::battle::Request;

/// Cap for one order's unit-id list. Matches a large multi-select without
/// allowing unbounded allocations from a hostile frame.
const MAX_IDS: usize = 16_000;
/// Cap for `typeId` / support keys; aligned with rules name / support limits.
const MAX_STR: usize = 256;
/// High bit of the id-count `u16`: delta+varint payload instead of raw `u32`s.
/// Safe because [`MAX_IDS`] < `0x8000`.
const IDS_DELTA: u16 = 0x8000;

const OP_MOVE: u8 = 1;
const OP_GATHER: u8 = 2;
const OP_GROUP_TARGET: u8 = 3;
const OP_DOCK: u8 = 4;
const OP_ATTACK: u8 = 5;
const OP_FORCE_ATTACK: u8 = 6;
const OP_ATTACK_GROUND: u8 = 7;
const OP_ATTACK_TERRAIN: u8 = 8;
const OP_PRODUCE: u8 = 9;
const OP_CANCEL: u8 = 10;
const OP_REPAIR: u8 = 11;
const OP_STOP: u8 = 12;
const OP_ATTACK_MOVE: u8 = 13;
const OP_GUARD: u8 = 14;
const OP_GUARD_AREA: u8 = 15;
const OP_ESCORT: u8 = 16;
const OP_SCATTER: u8 = 17;
const OP_BUILD: u8 = 18;
const OP_PAUSE_BUILD: u8 = 19;
const OP_PLACE: u8 = 20;
const OP_SELL: u8 = 21;
const OP_SELL_WALL: u8 = 22;
const OP_CANCEL_BUILD: u8 = 23;
const OP_CANCEL_ALL_BUILD: u8 = 24;
const OP_DEPLOY: u8 = 25;
const OP_SET_PRIMARY: u8 = 26;
const OP_DEPLOY_SELECTED: u8 = 27;
const OP_BOARD: u8 = 28;
const OP_UNLOAD: u8 = 29;
const OP_CAPTURE: u8 = 30;
const OP_PLANT_CHARGE: u8 = 31;
const OP_DISARM_CHARGE: u8 = 32;
const OP_ENGINEER_REPAIR: u8 = 33;
const OP_REPAIR_TARGET: u8 = 34;
const OP_INFILTRATE: u8 = 35;
const OP_ENTER_FACILITY: u8 = 36;
const OP_DEMOLISH: u8 = 37;
const OP_GARRISON: u8 = 38;
const OP_SUPPORT: u8 = 39;
const OP_CHRONO_SHIFT: u8 = 40;

/// Encode one battle order. Returns `None` for session ops or over-limit fields.
pub fn encode(req: &Request) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(32);
    match req {
        Request::Start(_) | Request::Step { .. } | Request::State {} => return None,

        Request::Move { ids, x, y } => {
            out.push(OP_MOVE);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::Gather { ids, x, y } => {
            out.push(OP_GATHER);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::GroupTarget { ids, target } => {
            out.push(OP_GROUP_TARGET);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Dock { ids, target } => {
            out.push(OP_DOCK);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Attack { ids, target } => {
            out.push(OP_ATTACK);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::ForceAttack { ids, target } => {
            out.push(OP_FORCE_ATTACK);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::AttackGround { ids, x, y } => {
            out.push(OP_ATTACK_GROUND);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::AttackTerrain { ids, x, y, force } => {
            out.push(OP_ATTACK_TERRAIN);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
            put_bool(&mut out, *force);
        }
        Request::Produce { kind } => {
            out.push(OP_PRODUCE);
            out.push(*kind);
        }
        Request::Cancel {} => out.push(OP_CANCEL),
        Request::Repair { id } => {
            out.push(OP_REPAIR);
            put_u32(&mut out, *id);
        }
        Request::Stop { ids } => {
            out.push(OP_STOP);
            put_ids(&mut out, ids)?;
        }
        Request::AttackMove { ids, x, y } => {
            out.push(OP_ATTACK_MOVE);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::Guard { ids } => {
            out.push(OP_GUARD);
            put_ids(&mut out, ids)?;
        }
        Request::GuardArea { ids, x, y } => {
            out.push(OP_GUARD_AREA);
            put_ids(&mut out, ids)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::Escort { ids, target } => {
            out.push(OP_ESCORT);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Scatter { ids } => {
            out.push(OP_SCATTER);
            put_ids(&mut out, ids)?;
        }
        Request::Build { type_id } => {
            out.push(OP_BUILD);
            put_str(&mut out, type_id)?;
        }
        Request::PauseBuild { type_id } => {
            out.push(OP_PAUSE_BUILD);
            put_str(&mut out, type_id)?;
        }
        Request::Place { x, y, type_id } => {
            out.push(OP_PLACE);
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
            put_opt_str(&mut out, type_id.as_deref())?;
        }
        Request::Sell { id } => {
            out.push(OP_SELL);
            put_u32(&mut out, *id);
        }
        Request::SellWall { x, y } => {
            out.push(OP_SELL_WALL);
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::CancelBuild { type_id } => {
            out.push(OP_CANCEL_BUILD);
            put_opt_str(&mut out, type_id.as_deref())?;
        }
        Request::CancelAllBuild { type_id } => {
            out.push(OP_CANCEL_ALL_BUILD);
            put_str(&mut out, type_id)?;
        }
        Request::Deploy { id } => {
            out.push(OP_DEPLOY);
            put_u32(&mut out, *id);
        }
        Request::SetPrimary { id } => {
            out.push(OP_SET_PRIMARY);
            put_u32(&mut out, *id);
        }
        Request::DeploySelected { ids } => {
            out.push(OP_DEPLOY_SELECTED);
            put_ids(&mut out, ids)?;
        }
        Request::Board { ids, target } => {
            out.push(OP_BOARD);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Unload { id } => {
            out.push(OP_UNLOAD);
            put_u32(&mut out, *id);
        }
        Request::Capture { id, target } => {
            out.push(OP_CAPTURE);
            put_u32(&mut out, *id);
            put_u32(&mut out, *target);
        }
        Request::PlantCharge { id, target } => {
            out.push(OP_PLANT_CHARGE);
            put_u32(&mut out, *id);
            put_u32(&mut out, *target);
        }
        Request::DisarmCharge { ids, target } => {
            out.push(OP_DISARM_CHARGE);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::EngineerRepair { id, target } => {
            out.push(OP_ENGINEER_REPAIR);
            put_u32(&mut out, *id);
            put_u32(&mut out, *target);
        }
        Request::RepairTarget { ids, target } => {
            out.push(OP_REPAIR_TARGET);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Infiltrate { id, target } => {
            out.push(OP_INFILTRATE);
            put_u32(&mut out, *id);
            put_u32(&mut out, *target);
        }
        Request::EnterFacility { ids, target } => {
            out.push(OP_ENTER_FACILITY);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Demolish { id, target } => {
            out.push(OP_DEMOLISH);
            put_u32(&mut out, *id);
            put_u32(&mut out, *target);
        }
        Request::Garrison { ids, target } => {
            out.push(OP_GARRISON);
            put_ids(&mut out, ids)?;
            put_u32(&mut out, *target);
        }
        Request::Support { key, x, y } => {
            out.push(OP_SUPPORT);
            put_str(&mut out, key)?;
            put_i32(&mut out, *x)?;
            put_i32(&mut out, *y)?;
        }
        Request::ChronoShift {
            key,
            source,
            target,
        } => {
            out.push(OP_CHRONO_SHIFT);
            put_str(&mut out, key)?;
            put_i32(&mut out, source[0])?;
            put_i32(&mut out, source[1])?;
            put_i32(&mut out, target[0])?;
            put_i32(&mut out, target[1])?;
        }
    }
    Some(out)
}

/// Range occupied by the selection on the wire, excluding opcode and
/// fixed-size target. This only describes layout. Always validate with decode.
pub fn selection(bytes: &[u8]) -> Option<&[u8]> {
    let tail = match *bytes.first()? {
        OP_MOVE | OP_GATHER | OP_ATTACK_GROUND | OP_ATTACK_MOVE | OP_GUARD_AREA => 8,
        OP_ATTACK_TERRAIN => 9,
        OP_GROUP_TARGET | OP_DOCK | OP_ATTACK | OP_FORCE_ATTACK | OP_ESCORT | OP_BOARD
        | OP_DISARM_CHARGE | OP_REPAIR_TARGET | OP_ENTER_FACILITY | OP_GARRISON => 4,
        OP_STOP | OP_GUARD | OP_SCATTER | OP_DEPLOY_SELECTED => 0,
        _ => return None,
    };
    let ids = bytes.get(1..bytes.len().checked_sub(tail)?)?;
    (ids.len() >= 3).then_some(ids)
}

/// Decode one battle order. Requires exact consumption of `bytes`.
pub fn decode(bytes: &[u8]) -> Option<Request> {
    let mut r = Reader { bytes, at: 0 };
    let op = r.u8()?;
    let req = match op {
        OP_MOVE => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::Move { ids, x, y }
        }
        OP_GATHER => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::Gather { ids, x, y }
        }
        OP_GROUP_TARGET => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::GroupTarget { ids, target }
        }
        OP_DOCK => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::Dock { ids, target }
        }
        OP_ATTACK => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::Attack { ids, target }
        }
        OP_FORCE_ATTACK => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::ForceAttack { ids, target }
        }
        OP_ATTACK_GROUND => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::AttackGround { ids, x, y }
        }
        OP_ATTACK_TERRAIN => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            let force = r.bool()?;
            Request::AttackTerrain { ids, x, y, force }
        }
        OP_PRODUCE => Request::Produce { kind: r.u8()? },
        OP_CANCEL => Request::Cancel {},
        OP_REPAIR => Request::Repair { id: r.u32()? },
        OP_STOP => Request::Stop { ids: r.ids()? },
        OP_ATTACK_MOVE => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::AttackMove { ids, x, y }
        }
        OP_GUARD => Request::Guard { ids: r.ids()? },
        OP_GUARD_AREA => {
            let ids = r.ids()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::GuardArea { ids, x, y }
        }
        OP_ESCORT => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::Escort { ids, target }
        }
        OP_SCATTER => Request::Scatter { ids: r.ids()? },
        OP_BUILD => Request::Build { type_id: r.str()? },
        OP_PAUSE_BUILD => Request::PauseBuild { type_id: r.str()? },
        OP_PLACE => {
            let x = r.i32()?;
            let y = r.i32()?;
            let type_id = r.opt_str()?;
            Request::Place { x, y, type_id }
        }
        OP_SELL => Request::Sell { id: r.u32()? },
        OP_SELL_WALL => {
            let x = r.i32()?;
            let y = r.i32()?;
            Request::SellWall { x, y }
        }
        OP_CANCEL_BUILD => Request::CancelBuild {
            type_id: r.opt_str()?,
        },
        OP_CANCEL_ALL_BUILD => Request::CancelAllBuild { type_id: r.str()? },
        OP_DEPLOY => Request::Deploy { id: r.u32()? },
        OP_SET_PRIMARY => Request::SetPrimary { id: r.u32()? },
        OP_DEPLOY_SELECTED => Request::DeploySelected { ids: r.ids()? },
        OP_BOARD => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::Board { ids, target }
        }
        OP_UNLOAD => Request::Unload { id: r.u32()? },
        OP_CAPTURE => {
            let id = r.u32()?;
            let target = r.u32()?;
            Request::Capture { id, target }
        }
        OP_PLANT_CHARGE => {
            let id = r.u32()?;
            let target = r.u32()?;
            Request::PlantCharge { id, target }
        }
        OP_DISARM_CHARGE => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::DisarmCharge { ids, target }
        }
        OP_ENGINEER_REPAIR => {
            let id = r.u32()?;
            let target = r.u32()?;
            Request::EngineerRepair { id, target }
        }
        OP_REPAIR_TARGET => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::RepairTarget { ids, target }
        }
        OP_INFILTRATE => {
            let id = r.u32()?;
            let target = r.u32()?;
            Request::Infiltrate { id, target }
        }
        OP_ENTER_FACILITY => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::EnterFacility { ids, target }
        }
        OP_DEMOLISH => {
            let id = r.u32()?;
            let target = r.u32()?;
            Request::Demolish { id, target }
        }
        OP_GARRISON => {
            let ids = r.ids()?;
            let target = r.u32()?;
            Request::Garrison { ids, target }
        }
        OP_SUPPORT => {
            let key = r.str()?;
            let x = r.i32()?;
            let y = r.i32()?;
            Request::Support { key, x, y }
        }
        OP_CHRONO_SHIFT => {
            let key = r.str()?;
            let sx = r.i32()?;
            let sy = r.i32()?;
            let tx = r.i32()?;
            let ty = r.i32()?;
            Request::ChronoShift {
                key,
                source: [sx, sy],
                target: [tx, ty],
            }
        }
        _ => return None,
    };
    r.done().then_some(req)
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) -> Option<()> {
    if v.unsigned_abs() > crate::battle::MAX_MAP_AXIS as u32 {
        return None;
    }
    out.extend_from_slice(&v.to_le_bytes());
    Some(())
}

fn put_bool(out: &mut Vec<u8>, v: bool) {
    out.push(u8::from(v));
}

fn put_ids(out: &mut Vec<u8>, ids: &[u32]) -> Option<()> {
    if ids.is_empty() || ids.len() > MAX_IDS {
        return None;
    }
    let n = u16::try_from(ids.len()).ok()?;

    let start = out.len();
    out.reserve(2 + ids.len());
    out.extend_from_slice(&(n | IDS_DELTA).to_le_bytes());
    let mut prev = 0u32;
    for &id in ids {
        put_varint(out, zigzag_encode(id.wrapping_sub(prev) as i32));
        prev = id;
    }

    // Prefer raw when compression is not strictly smaller (equal → raw).
    if out.len() - start - 2 >= ids.len() * 4 {
        out.truncate(start);
        out.extend_from_slice(&n.to_le_bytes());
        for &id in ids {
            put_u32(out, id);
        }
    }
    Some(())
}

fn put_varint(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
            out.push(b);
        } else {
            out.push(b);
            break;
        }
    }
}

fn zigzag_encode(n: i32) -> u32 {
    ((n << 1) ^ (n >> 31)) as u32
}

fn zigzag_decode(n: u32) -> i32 {
    ((n >> 1) as i32) ^ -((n & 1) as i32)
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Option<()> {
    if s.is_empty() || s.len() > MAX_STR {
        return None;
    }
    let n = u16::try_from(s.len()).ok()?;
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Some(())
}

fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) -> Option<()> {
    match s {
        None => {
            out.extend_from_slice(&0u16.to_le_bytes());
            Some(())
        }
        Some(s) => put_str(out, s),
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Option<i32> {
        let b = self.take(4)?;
        let x = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        (x.unsigned_abs() <= crate::battle::MAX_MAP_AXIS as u32).then_some(x)
    }

    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn ids(&mut self) -> Option<Vec<u32>> {
        let header = self.u16()?;
        let compressed = (header & IDS_DELTA) != 0;
        let n = usize::from(header & !IDS_DELTA);
        if n == 0 || n > MAX_IDS {
            return None;
        }
        let available = self.bytes.len() - self.at;
        if available < if compressed { n } else { 4 * n } {
            return None;
        }
        let mut ids = Vec::with_capacity(n);
        if compressed {
            let mut prev = 0u32;
            for _ in 0..n {
                let id = prev.wrapping_add(zigzag_decode(self.varint()?) as u32);
                ids.push(id);
                prev = id;
            }
        } else {
            for _ in 0..n {
                ids.push(self.u32()?);
            }
        }
        Some(ids)
    }

    /// Unsigned LEB128 `u32`. Rejects truncated, overlong, and overflowing forms.
    fn varint(&mut self) -> Option<u32> {
        let mut result = 0u32;
        for shift in (0..32).step_by(7) {
            let b = self.u8()?;
            if shift == 28 {
                // Fifth byte: at most 4 value bits, must terminate, and not overlong.
                if (b & !0x0f) != 0 || b == 0 {
                    return None;
                }
                result |= u32::from(b) << 28;
                return Some(result);
            }
            result |= u32::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                // Non-canonical trailing zero byte (overlong).
                if b == 0 && shift > 0 {
                    return None;
                }
                return Some(result);
            }
        }
        None
    }

    fn str(&mut self) -> Option<String> {
        let n = usize::from(self.u16()?);
        if n == 0 || n > MAX_STR {
            return None;
        }
        let raw = self.take(n)?;
        let s = std::str::from_utf8(raw).ok()?;
        Some(s.to_owned())
    }

    fn opt_str(&mut self) -> Option<Option<String>> {
        let n = usize::from(self.u16()?);
        if n == 0 {
            return Some(None);
        }
        if n > MAX_STR {
            return None;
        }
        let raw = self.take(n)?;
        let s = std::str::from_utf8(raw).ok()?;
        Some(Some(s.to_owned()))
    }

    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(req: Request) {
        let bytes = encode(&req).expect("encode");
        let out = decode(&bytes).expect("decode");
        assert_eq!(format!("{req:?}"), format!("{out:?}"));
        assert_eq!(encode(&out).expect("re-encode"), bytes);
    }

    #[test]
    fn roundtrips_all_ops() {
        let ids = vec![7, 3, 9];
        roundtrip(Request::Move {
            ids: ids.clone(),
            x: -2,
            y: 40,
        });
        roundtrip(Request::Gather {
            ids: ids.clone(),
            x: 1,
            y: 2,
        });
        roundtrip(Request::GroupTarget {
            ids: ids.clone(),
            target: 11,
        });
        roundtrip(Request::Dock {
            ids: ids.clone(),
            target: 12,
        });
        roundtrip(Request::Attack {
            ids: ids.clone(),
            target: 13,
        });
        roundtrip(Request::ForceAttack {
            ids: ids.clone(),
            target: 14,
        });
        roundtrip(Request::AttackGround {
            ids: ids.clone(),
            x: 5,
            y: 6,
        });
        roundtrip(Request::AttackTerrain {
            ids: ids.clone(),
            x: 5,
            y: 6,
            force: true,
        });
        roundtrip(Request::AttackTerrain {
            ids: ids.clone(),
            x: 0,
            y: 0,
            force: false,
        });
        roundtrip(Request::Produce { kind: 1 });
        roundtrip(Request::Cancel {});
        roundtrip(Request::Repair { id: 4 });
        roundtrip(Request::Stop { ids: ids.clone() });
        roundtrip(Request::AttackMove {
            ids: ids.clone(),
            x: 8,
            y: 9,
        });
        roundtrip(Request::Guard { ids: ids.clone() });
        roundtrip(Request::GuardArea {
            ids: ids.clone(),
            x: 3,
            y: 4,
        });
        roundtrip(Request::Escort {
            ids: ids.clone(),
            target: 15,
        });
        roundtrip(Request::Scatter { ids: ids.clone() });
        roundtrip(Request::Build {
            type_id: "GAPILE".into(),
        });
        roundtrip(Request::PauseBuild {
            type_id: "NAHAND".into(),
        });
        roundtrip(Request::Place {
            x: 10,
            y: 11,
            type_id: None,
        });
        roundtrip(Request::Place {
            x: 10,
            y: 11,
            type_id: Some("GAGATE".into()),
        });
        roundtrip(Request::Sell { id: 20 });
        roundtrip(Request::SellWall { x: 1, y: 2 });
        roundtrip(Request::CancelBuild { type_id: None });
        roundtrip(Request::CancelBuild {
            type_id: Some("GAPILL".into()),
        });
        roundtrip(Request::CancelAllBuild {
            type_id: "NATECH".into(),
        });
        roundtrip(Request::Deploy { id: 21 });
        roundtrip(Request::SetPrimary { id: 22 });
        roundtrip(Request::DeploySelected { ids: ids.clone() });
        roundtrip(Request::Board {
            ids: ids.clone(),
            target: 30,
        });
        roundtrip(Request::Unload { id: 31 });
        roundtrip(Request::Capture { id: 32, target: 33 });
        roundtrip(Request::PlantCharge { id: 34, target: 35 });
        roundtrip(Request::DisarmCharge {
            ids: ids.clone(),
            target: 36,
        });
        roundtrip(Request::EngineerRepair { id: 37, target: 38 });
        roundtrip(Request::RepairTarget {
            ids: ids.clone(),
            target: 39,
        });
        roundtrip(Request::Infiltrate { id: 40, target: 41 });
        roundtrip(Request::EnterFacility {
            ids: ids.clone(),
            target: 42,
        });
        roundtrip(Request::Demolish { id: 43, target: 44 });
        roundtrip(Request::Garrison {
            ids: ids.clone(),
            target: 45,
        });
        roundtrip(Request::Support {
            key: "NuclearMissile".into(),
            x: 50,
            y: 51,
        });
        roundtrip(Request::ChronoShift {
            key: "ChronoSphere".into(),
            source: [1, 2],
            target: [3, 4],
        });
    }

    #[test]
    fn rejects_session_ops() {
        assert!(encode(&Request::Start(Box::default())).is_none());
        assert!(
            encode(&Request::Step {
                ticks: 1,
                selected: Vec::new()
            })
            .is_none()
        );
        assert!(encode(&Request::State {}).is_none());
    }

    #[test]
    fn preserves_selection_order() {
        let req = Request::Move {
            ids: vec![9, 1, 9, 2],
            x: 0,
            y: 0,
        };
        let out = decode(&encode(&req).unwrap()).unwrap();
        match out {
            Request::Move { ids, .. } => assert_eq!(ids, vec![9, 1, 9, 2]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn id_list_boundaries_and_full_u32() {
        // Single id, including 0 / max.
        for id in [0u32, 1, u32::MAX] {
            roundtrip(Request::Stop { ids: vec![id] });
        }

        // Duplicates, reverse order, and wrapping-adjacent values.
        roundtrip(Request::Guard {
            ids: vec![9, 1, 9, 2, u32::MAX, 0, 0x8000_0000, 0x8000_0000, 42],
        });

        // Max-length list still round-trips (clustered → compressed).
        let many: Vec<u32> = (0..MAX_IDS as u32).collect();
        let bytes = encode(&Request::Scatter { ids: many.clone() }).expect("encode max");
        match decode(&bytes).expect("decode max") {
            Request::Scatter { ids } => assert_eq!(ids, many),
            other => panic!("{other:?}"),
        }
        assert_eq!(encode(&Request::Scatter { ids: many }).unwrap(), bytes);

        // Empty / over-cap rejected on encode.
        assert!(encode(&Request::Stop { ids: Vec::new() }).is_none());
        assert!(
            encode(&Request::Guard {
                ids: vec![1u32; MAX_IDS + 1]
            })
            .is_none()
        );
    }

    #[test]
    fn delta_compresses_clustered_ids() {
        let ids: Vec<u32> = (1_000..1_100).collect();
        let bytes = encode(&Request::Stop { ids }).expect("encode");
        let header = u16::from_le_bytes([bytes[1], bytes[2]]);
        assert_ne!(header & IDS_DELTA, 0, "clustered ids should use delta");
        assert_eq!(header & !IDS_DELTA, 100);
        let payload = bytes.len() - 3;
        let raw_payload = 100 * 4;
        assert!(
            payload < raw_payload / 2,
            "payload {payload} vs raw {raw_payload}"
        );
    }

    #[test]
    fn falls_back_to_raw_when_delta_not_smaller() {
        // Alternating 0 / 2^30 yields 5-byte zigzags; delta payload > raw.
        let ids: Vec<u32> = (0..8)
            .map(|i| if i % 2 == 0 { 0 } else { 0x4000_0000 })
            .collect();
        let bytes = encode(&Request::Stop { ids: ids.clone() }).expect("encode");
        let header = u16::from_le_bytes([bytes[1], bytes[2]]);
        assert_eq!(header & IDS_DELTA, 0, "unhelpful delta must stay raw");
        assert_eq!(header, 8);
        assert_eq!(bytes.len(), 1 + 2 + 8 * 4);
        roundtrip(Request::Stop { ids });
    }

    #[test]
    fn bad_packets() {
        assert!(
            encode(&Request::Move {
                ids: vec![1],
                x: i32::MIN,
                y: 0
            })
            .is_none()
        );
        assert!(decode(&[]).is_none());
        assert!(decode(&[0]).is_none());
        assert!(decode(&[255]).is_none());

        // Truncated move: op + count only.
        assert!(decode(&[OP_MOVE, 1, 0]).is_none());

        // Empty id list (raw and delta-flagged).
        assert!(decode(&[OP_STOP, 0, 0]).is_none());
        assert!(decode(&[OP_STOP, 0x00, 0x80]).is_none());
        assert!(encode(&Request::Stop { ids: Vec::new() }).is_none());

        // Over-long id list.
        let too_many = vec![1u32; MAX_IDS + 1];
        assert!(encode(&Request::Guard { ids: too_many }).is_none());

        // Count above MAX_IDS with delta flag.
        let over = (MAX_IDS as u16 + 1) | IDS_DELTA;
        assert!(decode(&[OP_STOP, over.to_le_bytes()[0], over.to_le_bytes()[1]]).is_none());

        // Truncated / overlong / overflowing delta varints.
        // Valid compressed [1]: header 0x8001, zigzag(1)=2.
        match decode(&[OP_STOP, 0x01, 0x80, 0x02]) {
            Some(Request::Stop { ids }) => assert_eq!(ids, vec![1]),
            other => panic!("{other:?}"),
        }
        assert!(decode(&[OP_STOP, 0x01, 0x80, 0x80]).is_none()); // truncated
        assert!(decode(&[OP_STOP, 0x01, 0x80, 0x82, 0x00]).is_none()); // overlong
        assert!(decode(&[OP_STOP, 0x01, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00]).is_none()); // 5-byte overlong
        assert!(decode(&[OP_STOP, 0x01, 0x80, 0xff, 0xff, 0xff, 0xff, 0x10]).is_none()); // overflow
        assert!(decode(&[OP_STOP, 0x01, 0x80, 0xff, 0xff, 0xff, 0xff, 0x8f]).is_none()); // 6th needed

        // Compressed count claims more varints than remain.
        assert!(decode(&[OP_STOP, 0x02, 0x80, 0x02]).is_none());

        // Trailing byte after a complete Cancel.
        assert!(decode(&[OP_CANCEL, 0]).is_none());

        // Force flag must be 0/1.
        let mut terrain = encode(&Request::AttackTerrain {
            ids: vec![1],
            x: 0,
            y: 0,
            force: false,
        })
        .unwrap();
        *terrain.last_mut().unwrap() = 2;
        assert!(decode(&terrain).is_none());

        // Empty / overlong required string.
        assert!(
            encode(&Request::Build {
                type_id: String::new()
            })
            .is_none()
        );
        assert!(
            encode(&Request::Support {
                key: "x".repeat(MAX_STR + 1),
                x: 0,
                y: 0
            })
            .is_none()
        );

        // Invalid UTF-8 in a string payload.
        let mut bad = vec![OP_BUILD, 2, 0, 0x80, 0x81];
        assert!(decode(&bad).is_none());
        bad = vec![OP_CANCEL_BUILD, 2, 0, 0xff, 0xfe];
        assert!(decode(&bad).is_none());

        // Optional empty Some("") rejected on encode; len 0 decodes as None.
        assert!(
            encode(&Request::Place {
                x: 0,
                y: 0,
                type_id: Some(String::new())
            })
            .is_none()
        );
        let place_none = encode(&Request::Place {
            x: 1,
            y: 2,
            type_id: None,
        })
        .unwrap();
        match decode(&place_none).unwrap() {
            Request::Place { type_id: None, .. } => {}
            other => panic!("{other:?}"),
        }

        // Count claims more bytes than remain.
        assert!(decode(&[OP_REPAIR]).is_none());
        assert!(decode(&[OP_BUILD, 4, 0, b'A']).is_none());
    }
}
