//! A reference is meaningful for one seat in one ordered stream only.
//! Recovery and admission always operate on independent, expanded orders.
use super::*;
use std::borrow::Cow;

const REPEAT: u8 = 6;
#[derive(Default)]
pub(in crate::lan) struct Stream {
    last: [Vec<u8>; ONLINE_MAX_SEATS],
}
impl Stream {
    pub(in crate::lan) fn order<'a>(
        &mut self,
        row: usize,
        packed: &'a [u8],
        sending: bool,
    ) -> Option<Cow<'a, [u8]>> {
        let cache = self.last.get_mut(row)?;
        let (&kind, body) = packed.split_last()?;
        if packed.len() > MAX_ORDER {
            return None;
        }
        if kind == REPEAT {
            let (&op, target) = body.split_first()?;
            if sending || cache.is_empty() || target.len() > 9 {
                return None;
            }
            let mut full = Vec::with_capacity(cache.len() + target.len() + 2);
            full.push(op);
            full.extend_from_slice(cache);
            full.extend_from_slice(target);
            if lan_order::selection(&full)? != cache.as_slice() {
                return None;
            }
            full.push(COMMAND);
            return Some(Cow::Owned(full));
        }
        if kind == COMMAND
            && let Some(ids) = lan_order::selection(body)
        {
            if sending && ids == cache.as_slice() {
                let mut short = Vec::with_capacity(packed.len() - ids.len());
                short.push(body[0]);
                short.extend_from_slice(&body[1 + ids.len()..]);
                short.push(REPEAT);
                return Some(Cow::Owned(short));
            }
            cache.clear();
            cache.extend_from_slice(ids);
        }
        Some(Cow::Borrowed(packed))
    }
    pub(in crate::lan) fn frame<'a>(
        &mut self,
        bytes: &'a [u8],
        sending: bool,
    ) -> Option<Cow<'a, [u8]>> {
        if bytes.len() == 5 {
            return Some(Cow::Borrowed(bytes));
        }
        let mut buf = Vec::with_capacity(bytes.len());
        buf.extend_from_slice(bytes.get(..5)?);
        let mut cursor = &bytes[5..];
        let mut count = 0;
        while !cursor.is_empty() {
            count += 1;
            if count > MAX_COUNT {
                return None;
            }
            let size = u32::from_le_bytes(cursor.get(1..5)?.try_into().ok()?) as usize;
            let next = cursor.get(5..)?.get(..size)?;
            let packed = self.order(cursor[0] as usize, next, sending)?;
            if buf.len() + 5 + packed.len() > FRAME {
                return None;
            }
            buf.push(cursor[0]);
            buf.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            buf.extend_from_slice(&packed);
            cursor = &cursor[5 + size..];
        }
        Some(Cow::Owned(buf))
    }
}

#[derive(Default)]
pub(in crate::lan) struct Outbox {
    orders: VecDeque<Vec<u8>>,
    bytes: usize,
}
impl Outbox {
    pub(in crate::lan) fn check(&self, size: usize) -> Result<(), String> {
        if self.orders.len() >= MAX_COUNT || self.bytes + size > FRAME * 4 {
            return Err("Too many outstanding LAN orders".into());
        }
        Ok(())
    }
    pub(in crate::lan) fn sent(&mut self, data: Vec<u8>) {
        self.bytes += data.len();
        self.orders.push_back(data);
    }
    pub(in crate::lan) fn confirm(
        &mut self,
        local: usize,
        mut sealed: &[u8],
    ) -> Result<(), String> {
        // Called only after decoding the complete frame with turn::decode.
        sealed = &sealed[5..];
        while !sealed.is_empty() {
            let len = u32::from_le_bytes(sealed[1..5].try_into().unwrap()) as usize;
            if sealed[0] as usize == local {
                let order = self
                    .orders
                    .pop_front()
                    .ok_or("Unexpected local LAN order")?;
                if order != sealed[5..5 + len] {
                    return Err("Modified local LAN order".into());
                }
                self.bytes -= len;
            }
            sealed = &sealed[5 + len..];
        }
        Ok(())
    }
    pub(in crate::lan) fn pending(self) -> VecDeque<Vec<u8>> {
        self.orders
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_selection_survives_opcode_change_and_is_scoped_to_seat() {
        let ids: Vec<_> = (0..4096).collect();
        let a = Input::Order(Request::Move {
            ids: ids.clone(),
            x: 2,
            y: 3,
        })
        .pack()
        .unwrap();
        let b = Input::Order(Request::Attack {
            ids: ids.clone(),
            target: 17,
        })
        .pack()
        .unwrap();
        let mut tx = Stream::default();
        let mut rx = Stream::default();
        let first = tx.order(1, &a, true).unwrap();
        let repeat = tx.order(1, &b, true).unwrap();
        assert!(rx.order(1, &repeat, false).is_none());
        assert_eq!(&*rx.order(1, &first, false).unwrap(), a);
        assert!(rx.order(0, &repeat, false).is_none());
        assert_eq!(&*rx.order(1, &repeat, false).unwrap(), b);
        assert_eq!(repeat.len(), 6);
        assert_eq!(first.len(), 4108);
        let mut reversed = ids;
        reversed.reverse();
        let changed = Input::Order(Request::Guard { ids: reversed })
            .pack()
            .unwrap();
        assert_eq!(&*tx.order(1, &changed, true).unwrap(), changed);
        assert!(rx.order(1, &[9, REPEAT], false).is_none());
    }
}
