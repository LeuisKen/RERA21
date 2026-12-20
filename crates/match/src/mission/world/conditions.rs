//! World-side condition helpers: event source/target roles, immediate entry
//! vs compound classification, delivered-entry dedup, and bridge piece state.
//!
//! Immediate EnteredBy (1 / 59) must be deliverable before same-tick capture
//! OwnerChanged so entry actions can disable linked loss triggers. Compound
//! triggers that also need a non-entry discrete pulse stay deferred and must
//! not re-consume an already-delivered entry.

use std::collections::{HashMap, HashSet};

use super::super::TriggerEvent;


/// Kinds whose runtime pulse is specifically EnterObject (building / transport).
#[inline]
pub(super) fn needs_object_enter(kind: u32) -> bool {
    matches!(kind, 1 | 59)
}

/// Factory-valid event-driven kinds (pulse / discrete), excluding pure state polls.
#[inline]
pub(super) fn is_event_driven(kind: u32) -> bool {
    matches!(
        kind,
        1 | 2 | 6 | 7
            | 14
            | 15
            | 16
            | 19
            | 20
            | 21
            | 22
            | 25
            | 26
            | 29
            | 31
            | 33
            | 34
            | 38..=44
            | 48
            | 49
            | 50
            | 53
            | 54
            | 55
            | 56
            | 59
    )
}

/// True when every event-driven condition on the trigger accepts EnterObject.
/// Such triggers may fire as soon as `CampaignEvent::Enter` is observed, before
/// later OwnerChanged / Destroyed pulses in the same chain are evaluated.
pub(super) fn is_immediate_entry_set(events: &[TriggerEvent]) -> bool {
    let mut saw_enter = false;
    let mut saw_driven = false;
    for ev in events {
        if !is_event_driven(ev.kind) {
            continue;
        }
        saw_driven = true;
        if needs_object_enter(ev.kind) {
            saw_enter = true;
            continue;
        }
        // Any other discrete pulse blocks immediate delivery.
        return false;
    }
    saw_driven && saw_enter
}

/// Has an EnterObject condition plus at least one other discrete pulse
/// (e.g. EnteredBy + DestroyedOrCaptured on the same tag).
pub(super) fn is_compound_entry_set(events: &[TriggerEvent]) -> bool {
    let mut has_enter = false;
    let mut has_other = false;
    for ev in events {
        if !is_event_driven(ev.kind) {
            continue;
        }
        if needs_object_enter(ev.kind) {
            has_enter = true;
        } else {
            has_other = true;
        }
        if has_enter && has_other {
            return true;
        }
    }
    false
}

/// Stable key for one immediately delivered EnterObject pulse.
///
/// Keyed by trigger index + target so a same-tag compound trigger still sees
/// the enter (baseline filters only the instances that already ran immediate).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct EntryKey {
    pub trigger: u32,
    pub target: u32,
}

/// Per-advance ledger of immediately delivered EnterObject pulses.
/// Compound OnceAll consume skips re-debiting only for these trigger instances.
#[derive(Default)]
pub(super) struct DeliveredEntries {
    keys: HashSet<EntryKey>,
}

impl DeliveredEntries {
    pub(super) fn clear(&mut self) {
        self.keys.clear();
    }

    pub(super) fn note(&mut self, trigger: u32, target: u32) -> bool {
        self.keys.insert(EntryKey { trigger, target })
    }

    pub(super) fn contains(&self, trigger: u32, target: u32) -> bool {
        self.keys.contains(&EntryKey { trigger, target })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.keys.len()
    }
}

/// One campaign loss / enter subject with explicit source and target roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EventSubject {
    /// Object the condition watches (entered building, destroyed unit, …).
    pub target: u32,
    /// Actor / attacker id when known; `0` means source-free (never event 7).
    pub source: u32,
}

impl EventSubject {
    #[inline]
    pub(super) fn enter(target: u32, actor: u32) -> Self {
        Self {
            target,
            source: actor,
        }
    }

    #[inline]
    pub(super) fn destroyed(id: u32, attacker: u32) -> Self {
        Self {
            target: id,
            source: attacker,
        }
    }

    #[inline]
    pub(super) fn sourced_kill(&self) -> bool {
        self.source != 0
    }
}

/// Append `id` once; returns whether it was newly inserted.
#[inline]
pub(super) fn push_unique(ids: &mut Vec<u32>, id: u32) -> bool {
    if ids.contains(&id) {
        return false;
    }
    ids.push(id);
    true
}

/// Bridge overlay HP snapshot → collapse pulses for event 31.
///
/// Cell keys use the same `y * 1000 + x` packing as CellTags. A pulse fires
/// when a previously living piece reaches `hp == 0`. Tag filter is applied by
/// the caller against `cell_to_tag`.
#[derive(Default)]
pub(super) struct BridgeState {
    /// Living piece cell key → hp (seeded on first observe).
    prev: HashMap<i32, u16>,
    /// Scratch next map; swapped with `prev` each observe.
    next: HashMap<i32, u16>,
    /// Collapsed cell keys this advance (0 = wildcard any-bridge sentinel unused).
    pulses: Vec<i32>,
    seeded: bool,
}

impl BridgeState {
    pub(super) fn clear_pulses(&mut self) {
        self.pulses.clear();
    }

    pub(super) fn pulses(&self) -> &[i32] {
        &self.pulses
    }

    pub(super) fn seeded(&self) -> bool {
        self.seeded
    }

    /// Diff living bridge pieces. `pieces` yields `(x, y, hp)` for each piece
    /// still registered (including `hp == 0` wrecks so collapse is visible).
    pub(super) fn observe(&mut self, pieces: impl Iterator<Item = (i32, i32, u16)>) {
        self.pulses.clear();
        self.next.clear();
        for (x, y, hp) in pieces {
            let Some(cell) = cell_key(x, y) else {
                continue;
            };
            if hp > 0 {
                self.next.insert(cell, hp);
            } else if self.seeded && self.prev.remove(&cell).is_some() {
                // Consume the prior cell once, even for repeated wreck records.
                self.pulses.push(cell);
            }
        }
        if self.seeded {
            for &cell in self.prev.keys() {
                if !self.next.contains_key(&cell) {
                    self.pulses.push(cell);
                }
            }
        }
        std::mem::swap(&mut self.prev, &mut self.next);
        self.seeded = true;
    }

    /// Event 31: any collapse this advance, optionally restricted to CellTag cells.
    pub(super) fn matches(&self, tagged_cells: Option<&[i32]>) -> bool {
        if self.pulses.is_empty() {
            return false;
        }
        let Some(cells) = tagged_cells else {
            // No tag binding → any bridge collapse on the map.
            return true;
        };
        if cells.is_empty() {
            return true;
        }
        self.pulses
            .iter()
            .any(|p| cells.binary_search(p).is_ok() || cells.contains(p))
    }
}

fn cell_key(x: i32, y: i32) -> Option<i32> {
    if x < 0 || y < 0 {
        return None;
    }
    y.checked_mul(1000)?.checked_add(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::TriggerEvent;

    fn ev(kind: u32) -> TriggerEvent {
        TriggerEvent {
            kind,
            param: 0,
            type_name: None,
        }
    }

    #[test]
    fn immediate_entry_only_vs_compound() {
        assert!(is_immediate_entry_set(&[ev(1)]));
        assert!(is_immediate_entry_set(&[ev(1), ev(59)]));
        assert!(is_immediate_entry_set(&[ev(8), ev(1)])); // AnyEvent is not driven
        assert!(!is_immediate_entry_set(&[ev(1), ev(29)]));
        assert!(is_compound_entry_set(&[ev(1), ev(29)]));
        assert!(!is_compound_entry_set(&[ev(1)]));
        assert!(!is_immediate_entry_set(&[ev(29)]));
        assert!(!is_immediate_entry_set(&[]));
    }

    #[test]
    fn sourced_kill_rejects_zero_attacker() {
        assert!(!EventSubject::destroyed(5, 0).sourced_kill());
        assert!(EventSubject::destroyed(5, 9).sourced_kill());
        let enter = EventSubject::enter(20, 9);
        assert_eq!(enter.target, 20);
        assert_eq!(enter.source, 9);
    }

    #[test]
    fn delivered_entries_dedup_per_trigger() {
        let mut d = DeliveredEntries::default();
        assert!(d.note(0, 20));
        assert!(!d.note(0, 20));
        assert!(d.note(0, 21));
        // Same target on another trigger is independent (compound peer).
        assert!(d.note(1, 20));
        assert!(d.contains(0, 20));
        assert!(d.contains(1, 20));
        assert!(!d.contains(2, 20));
        assert_eq!(d.len(), 3);
        d.clear();
        assert!(d.is_empty());
    }

    #[test]
    fn push_unique_dedups() {
        let mut v = Vec::new();
        assert!(push_unique(&mut v, 3));
        assert!(!push_unique(&mut v, 3));
        assert!(push_unique(&mut v, 4));
        assert_eq!(v, vec![3, 4]);
    }

    #[test]
    fn bridge_state_seed_then_collapse_and_remove() {
        let mut b = BridgeState::default();
        // Seed two living pieces.
        b.observe([(2, 3, 100), (3, 3, 80)].into_iter());
        assert!(b.pulses().is_empty());
        assert!(b.seeded());

        // Collapse (2,3); keep (3,3). Cell key = y*1000+x → 3002.
        b.observe([(2, 3, 0), (3, 3, 80)].into_iter());
        assert_eq!(b.pulses(), &[3002]);
        assert!(b.matches(None));
        assert!(b.matches(Some(&[3002])));
        assert!(!b.matches(Some(&[9999])));

        // Full remove of last piece (3,3) → 3003.
        b.observe(std::iter::empty());
        assert_eq!(b.pulses(), &[3003]);
    }

    #[test]
    fn large_collapse_and_entry_sets_keep_their_last_targets_once() {
        let mut b = BridgeState::default();
        b.observe((0..600).map(|x| (x, 1, 100)));
        b.observe((0..300).flat_map(|x| [(x, 1, 0), (x, 1, 0)]));
        assert_eq!(b.pulses().len(), 600);
        assert!(b.matches(Some(&[1599])));
        let mut delivered = DeliveredEntries::default();
        for id in 1..=4100 {
            assert!(delivered.note(1, id));
        }
        assert!(!delivered.note(1, 4100));
        assert!(delivered.contains(1, 4100));
    }

}
