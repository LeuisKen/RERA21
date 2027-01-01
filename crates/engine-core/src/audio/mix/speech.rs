//! Announcement arbitration and sample-timed separation from the preceding line.
use super::super::{
    Play,
    catalog::{Id, Utterance},
};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Speech {
    urgent: VecDeque<Play>,
    critical: VecDeque<Play>,
    pending: Option<(Play, u8)>,
    queues: [VecDeque<Play>; 4],
    waiting: Vec<bool>,
    current: Option<Id>,
    available: u64,
    concluded: bool,
}

impl Speech {
    pub(super) fn new(specs: usize) -> Self {
        Self {
            waiting: vec![false; specs],
            ..Self::default()
        }
    }

    pub(super) fn clear(&mut self) {
        self.current = None;
        self.available = 0;
        self.concluded = false;
        self.clear_queue();
    }

    fn clear_queue(&mut self) {
        self.urgent.clear();
        self.critical.clear();
        self.pending = None;
        for list in &mut self.queues {
            list.clear();
        }
        self.waiting.fill(false);
    }

    /// A result ends the stream of battle alerts. Keep the playing line and
    /// its sample gap, then any already queued elimination and the verdict.
    /// Neither can be displaced by a unit loss during the closing turns.
    pub(super) fn conclude(&mut self, verdict: Id, defeat: Option<Id>) {
        if self.concluded {
            return;
        }
        self.concluded = true;
        let queued = defeat.filter(|&id| self.waiting[id]);
        self.clear_queue();
        for id in queued.into_iter().chain([verdict]) {
            self.urgent.push_back(Play::ui(id));
            self.waiting[id] = true;
        }
    }

    pub(super) fn ended(&mut self, last: u64, rate: u32) {
        self.available = last.saturating_add(u64::from(rate.div_ceil(2)));
    }

    /// True when the playing line must also be stopped.
    pub(super) fn submit(&mut self, p: Play, mode: Utterance, priority: u8, now: u64) -> bool {
        if self.concluded {
            return false;
        }
        if now >= self.available {
            self.current = None;
        }
        if self.current == Some(p.id) {
            return false;
        }
        let cut = mode == Utterance::Interrupt && self.current.is_some();
        if cut {
            self.clear();
        }
        if self.waiting[p.id] {
            return false;
        }
        match mode {
            Utterance::QueuedInterrupt => self.urgent.push_back(p),
            Utterance::Queue => self.queues[usize::from(priority.clamp(1, 4) - 1)].push_back(p),
            _ if priority == 4 => self.critical.push_back(p),
            _ => {
                if !self.urgent.is_empty()
                    || !self.critical.is_empty()
                    || self.pending.is_some_and(|(_, old)| old >= priority)
                {
                    return false;
                }
                self.drop_pending();
                self.pending = Some((p, priority));
            }
        }
        self.waiting[p.id] = true;
        cut
    }

    fn drop_pending(&mut self) {
        if let Some((p, _)) = self.pending.take() {
            self.waiting[p.id] = false;
        }
    }

    /// The returned offset is relative to the current audio block. The
    /// previous line remains current during the gap, including for deduplication.
    pub(super) fn take(&mut self, clock: u64, frames: usize) -> Option<(Play, usize)> {
        if self.available >= clock.saturating_add(frames as u64) {
            return None;
        }
        self.current = None;
        let p = if let Some(p) = self
            .urgent
            .pop_front()
            .or_else(|| self.critical.pop_front())
        {
            self.drop_pending();
            p
        } else if let Some((p, _)) = self.pending.take() {
            p
        } else {
            self.queues.iter_mut().rev().find_map(VecDeque::pop_front)?
        };
        self.waiting[p.id] = false;
        Some((p, self.available.saturating_sub(clock) as usize))
    }

    pub(super) fn started(&mut self, id: Id) {
        self.current = Some(id);
        self.available = u64::MAX;
    }

    pub(super) fn queued(&self) -> bool {
        self.pending.is_some()
            || !self.urgent.is_empty()
            || !self.critical.is_empty()
            || self.queues.iter().any(|list| !list.is_empty())
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.queues.iter().map(VecDeque::len).sum::<usize>()
            + self.urgent.len()
            + self.critical.len()
            + usize::from(self.pending.is_some())
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        assert_eq!(self.queued(), self.len() != 0);
        !self.queued()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Utterance::*;
    #[test]
    fn critical_discards_the_slot_and_fifo_keeps_equal_priorities() {
        let mut q = Speech::new(12);
        for (id, ty, priority) in [
            (1, Queue, 4),
            (2, Queue, 4),
            (2, Queue, 4),
            (3, Queue, 1),
            (4, Standard, 1),
            (5, Standard, 3),
            (6, Standard, 2),
            (7, Standard, 4),
            (8, QueuedInterrupt, 1),
        ] {
            assert!(!q.submit(Play::ui(id), ty, priority, 0));
        }
        assert_eq!(q.len(), 6);
        for id in [8, 7, 1, 2, 3] {
            assert_eq!(q.take(0, 1).unwrap().0.id, id);
        }
        assert!(q.is_empty());
        for id in [4, 5, 6] {
            q.submit(Play::ui(id), Standard, 2, 0);
        }
        assert_eq!(q.take(0, 1).unwrap().0.id, 4);
    }
    #[test]
    fn result_preserves_live_eliminations_and_displaces_routine_alerts() {
        let mut q = Speech::new(6);
        q.started(0);
        for _ in 0..2 {
            q.submit(Play::ui(1), Queue, 3, 0);
        }
        q.submit(Play::ui(2), Standard, 3, 0);
        q.conclude(3, Some(1));
        q.conclude(3, Some(1));
        assert!(!q.submit(Play::ui(4), Interrupt, 4, 0));
        assert!(q.take(0, 1).is_none());
        q.ended(7, 44100);
        assert_eq!(q.take(22055, 4).map(|(p, n)| (p.id, n)), Some((1, 2)));
        q.started(1);
        q.ended(23000, 44100);
        assert_eq!(q.take(45050, 1).unwrap().0.id, 3);
        assert!(q.is_empty());
        q.clear();
        q.submit(Play::ui(2), Standard, 3, 0);
        assert_eq!(q.take(0, 1).unwrap().0.id, 2);
        q.conclude(3, Some(1));
        assert_eq!(q.take(0, 1).unwrap().0.id, 3);
        assert!(q.is_empty());
    }

    #[test]
    fn announcement_gap_survives_partial_blocks_and_interrupts_clear_it() {
        for rate in [44100, 48000] {
            let mut q = Speech::new(5);
            q.started(1);
            q.ended(1023, rate);
            let due = 1023 + u64::from(rate / 2);
            q.submit(Play::ui(1), Queue, 3, 1100);
            q.submit(Play::ui(2), Queue, 3, 1100);
            assert_eq!(q.len(), 1);
            assert!(q.take(due - 7, 7).is_none());
            assert_eq!(q.take(due - 7, 8).unwrap().1, 7);
            q.started(2);
            q.submit(Play::ui(1), Queue, 1, due);
            assert!(q.submit(Play::ui(3), Interrupt, 1, due));
            assert_eq!(q.take(due, 1).unwrap().0.id, 3);
            assert!(q.is_empty());
        }
    }
}
