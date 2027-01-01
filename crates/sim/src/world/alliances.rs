//! Directional / mutual alliance edges for world diplomacy.
//! Continuous sparse pair table — no string keys, no per-tick allocation.

pub use rera21_profiles::seats::SIDE_MAX;
const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Forward,
    Reverse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllianceStatus {
    Requested,
    Formed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Alliance {
    pub formed: bool,
    pub directions: Option<[bool; 2]>,
}

impl Alliance {
    /// Whether this alliance permits travel in `direction`.
    /// Unformed links refuse both ways. `None` directions mean mutual assent.
    pub fn allows(self, direction: Direction) -> bool {
        if !self.formed {
            return false;
        }
        match self.directions {
            None => true,
            Some(flags) => match direction {
                Direction::Forward => flags[0],
                Direction::Reverse => flags[1],
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PairRow {
    a: u8,
    b: u8,
    status: AllianceStatus,
    /// Map-defined reciprocal sight without granting local control.
    shares_vision: bool,
    /// Scenario `Allies=` masks; `None` = ordinary mutual MP edge.
    directions: Option<[bool; 2]>,
}

/// Sparse alliance table keyed by unordered side pairs.
#[derive(Clone, Debug)]
pub struct AllianceTable {
    rows: Vec<PairRow>,
    /// Triangular index of unordered pairs. One-based row offsets preserve
    /// zero for absent edges. Grows only to the largest allied side in use.
    positions: Vec<u16>,
    /// Registered combatant bits (seat presence; independent of team id).
    combatant: [bool; SIDE_SLOTS],
    /// AI / CPU seat bits (human seats stay false).
    ai: [bool; SIDE_SLOTS],
}

impl Default for AllianceTable {
    fn default() -> Self {
        Self::new()
    }
}

impl AllianceTable {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            positions: Vec::new(),
            combatant: [false; SIDE_SLOTS],
            ai: [false; SIDE_SLOTS],
        }
    }

    /// Register or refresh a combatant seat. Team is stored elsewhere; not folded in.
    pub fn set_combatant(&mut self, side: u8, present: bool, ai: bool) {
        let Some(i) = slot(side) else {
            return;
        };
        self.combatant[i] = present;
        self.ai[i] = present && ai;
        if !present {
            self.break_all_involving(side);
        }
    }

    pub fn is_combatant(&self, side: u8) -> bool {
        slot(side).is_some_and(|i| self.combatant[i])
    }

    pub fn is_ai(&self, side: u8) -> bool {
        slot(side).is_some_and(|i| self.ai[i])
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.positions.clear();
        self.combatant = [false; SIDE_SLOTS];
        self.ai = [false; SIDE_SLOTS];
    }

    pub fn pair_count(&self) -> usize {
        self.rows.len()
    }

    /// Snapshot of one pair as a directional [`Alliance`] from `from` toward `to`.
    pub fn edge(&self, from: u8, to: u8) -> Alliance {
        if from == to {
            return Alliance {
                formed: true,
                directions: None,
            };
        }
        let Some(row) = self.find(from, to) else {
            return Alliance::default();
        };
        let formed = row.status == AllianceStatus::Formed;
        let directions = row.directions.map(|flags| {
            if row.a == from {
                flags
            } else {
                [flags[1], flags[0]]
            }
        });
        Alliance { formed, directions }
    }

    pub fn status_of(&self, a: u8, b: u8) -> Option<AllianceStatus> {
        self.find(a, b).map(|r| r.status)
    }

    pub fn shares_vision_flag(&self, a: u8, b: u8) -> bool {
        self.find(a, b)
            .is_some_and(|r| r.status == AllianceStatus::Formed && r.shares_vision)
    }

    /// Directional formed check (scenario masks honoured).
    pub fn are_allied(&self, from: u8, to: u8) -> bool {
        self.edge(from, to).allows(Direction::Forward)
    }

    /// Mutual formed alliance (both directions).
    pub fn are_mutual(&self, a: u8, b: u8) -> bool {
        self.are_allied(a, b) && self.are_allied(b, a)
    }

    /// Human combatant may receive an alliance request.
    pub fn can_request(&self, side: u8) -> bool {
        self.is_combatant(side) && !self.is_ai(side)
    }

    /// Forming `a`↔`b` must leave at least one other hostile pair among combatants.
    pub fn can_form(&self, a: u8, b: u8) -> bool {
        if a == b || !self.is_combatant(a) || !self.is_combatant(b) {
            return false;
        }
        // A hostile touching either endpoint (excluding the proposed
        // edge itself) already witnesses another hostile pair.
        let hostile_remains = |side| {
            (0..=SIDE_MAX).any(|other| {
                other != a
                    && other != b
                    && self.is_combatant(other)
                    && !self.are_mutual(side, other)
            })
        };
        hostile_remains(a) && hostile_remains(b)
    }

    pub fn request(&mut self, from: u8, to: u8) -> bool {
        if !self.can_request(to) || !self.can_form(from, to) {
            return false;
        }
        if self.find(from, to).is_some() {
            return false;
        }
        self.push(from, to, AllianceStatus::Requested, true, None)
    }

    pub fn cancel_request(&mut self, from: u8, to: u8) -> bool {
        let Some(i) = self.find_index(from, to) else {
            return false;
        };
        let row = self.rows[i];
        if row.status != AllianceStatus::Requested || row.a != from {
            return false;
        }
        self.remove_at(i);
        true
    }

    pub fn accept_request(&mut self, from: u8, to: u8) -> bool {
        if !self.can_form(from, to) {
            return false;
        }
        let Some(i) = self.find_index(from, to) else {
            return false;
        };
        let row = &mut self.rows[i];
        if row.status != AllianceStatus::Requested || row.a != from {
            return false;
        }
        row.status = AllianceStatus::Formed;
        true
    }

    /// Force a formed edge. `scenario` installs a one-way mask from `from`→`to`.
    ///
    /// Non-scenario re-form of an already mutual Formed edge is idempotent
    /// (returns true, ORs `shares_vision`) — bool API instead of throwing.
    pub fn set_formed(&mut self, from: u8, to: u8, scenario: bool, shares_vision: bool) -> bool {
        if from == to {
            return false;
        }
        if !scenario && !self.can_form(from, to) {
            // Already mutual Formed: treat as success (bool API vs baseline throw).
            if self.are_mutual(from, to) {
                if let Some(i) = self.find_index(from, to) {
                    self.rows[i].shares_vision |= shares_vision;
                    self.rows[i].directions = None;
                }
                return true;
            }
            return false;
        }
        if let Some(i) = self.find_index(from, to) {
            if scenario {
                let row = &mut self.rows[i];
                if let Some(dirs) = row.directions.as_mut() {
                    if row.a == from {
                        dirs[0] = true;
                    } else {
                        dirs[1] = true;
                    }
                } else {
                    row.directions = Some(if row.a == from {
                        [true, false]
                    } else {
                        [false, true]
                    });
                }
                row.shares_vision |= shares_vision;
                row.status = AllianceStatus::Formed;
                return true;
            }
            // Duplicate non-scenario Formed mutual edge: idempotent OK.
            if self.rows[i].status == AllianceStatus::Formed && self.are_mutual(from, to) {
                self.rows[i].shares_vision |= shares_vision;
                self.rows[i].directions = None;
                return true;
            }
            return false;
        }
        let directions = if scenario { Some([true, false]) } else { None };
        // Scenario rows store `from` as `a` so the initial one-way mask is a→b.
        self.push(from, to, AllianceStatus::Formed, shares_vision, directions)
    }

    pub fn break_alliance(&mut self, from: u8, to: u8) -> bool {
        let Some(i) = self.find_index(from, to) else {
            return false;
        };
        if self.rows[i].status != AllianceStatus::Formed || !self.are_allied(from, to) {
            return false;
        }
        let row = &mut self.rows[i];
        if let Some(dirs) = row.directions.as_mut() {
            if row.a == from {
                dirs[0] = false;
            } else {
                dirs[1] = false;
            }
            if dirs[0] || dirs[1] {
                return true;
            }
        }
        self.remove_at(i);
        true
    }

    /// Fill `out` with mutual allies of `side`. Returns written count.
    pub fn allies_into(&self, side: u8, out: &mut [u8]) -> usize {
        let mut n = 0;
        let len = self.rows.len();
        for i in 0..len {
            let row = self.rows[i];
            if row.status != AllianceStatus::Formed {
                continue;
            }
            let other = if row.a == side {
                row.b
            } else if row.b == side {
                row.a
            } else {
                continue;
            };
            if !self.are_allied(side, other) {
                continue;
            }
            if n < out.len() {
                out[n] = other;
                n += 1;
            }
        }
        n
    }

    /// Whether any mutual hostile pair still includes a living human combatant.
    pub fn human_hostility_remains<F>(&self, living: F) -> bool
    where
        F: Fn(u8) -> bool,
    {
        for s in 0..=SIDE_MAX {
            if !self.is_combatant(s) || !living(s) {
                continue;
            }
            for t in (s + 1)..=SIDE_MAX {
                if !self.is_combatant(t) || !living(t) {
                    continue;
                }
                if self.are_mutual(s, t) {
                    continue;
                }
                if !self.is_ai(s) || !self.is_ai(t) {
                    return true;
                }
            }
        }
        false
    }

    fn break_all_involving(&mut self, side: u8) {
        let mut i = 0;
        while i < self.rows.len() {
            if self.rows[i].a == side || self.rows[i].b == side {
                self.remove_at(i);
            } else {
                i += 1;
            }
        }
    }

    fn find(&self, a: u8, b: u8) -> Option<&PairRow> {
        self.find_index(a, b).map(|i| &self.rows[i])
    }

    fn pair_key(a: u8, b: u8) -> usize {
        let hi = usize::from(a.max(b));
        hi * (hi - 1) / 2 + usize::from(a.min(b))
    }

    fn find_index(&self, a: u8, b: u8) -> Option<usize> {
        if a == b {
            return None;
        }
        usize::from(*self.positions.get(Self::pair_key(a, b))?).checked_sub(1)
    }

    fn push(
        &mut self,
        a: u8,
        b: u8,
        status: AllianceStatus,
        shares_vision: bool,
        directions: Option<[bool; 2]>,
    ) -> bool {
        if a == b {
            return false;
        }
        let key = Self::pair_key(a, b);
        if self.positions.len() <= key {
            self.positions.resize(key + 1, 0);
        }
        // At most 256 * 255 / 2 distinct pairs of u8 side IDs.
        self.positions[key] = (self.rows.len() + 1) as u16;
        self.rows.push(PairRow {
            a,
            b,
            status,
            shares_vision,
            directions,
        });
        true
    }

    fn remove_at(&mut self, i: usize) {
        if i < self.rows.len() {
            let removed = self.rows.swap_remove(i);
            self.positions[Self::pair_key(removed.a, removed.b)] = 0;
            if let Some(moved) = self.rows.get(i) {
                self.positions[Self::pair_key(moved.a, moved.b)] = (i + 1) as u16;
            }
        }
    }
}

fn slot(side: u8) -> Option<usize> {
    if side <= SIDE_MAX {
        Some(side as usize)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutual_request_accept_and_break() {
        let mut t = AllianceTable::new();
        t.set_combatant(0, true, false);
        t.set_combatant(1, true, false);
        t.set_combatant(4, true, true);
        assert!(t.request(0, 1));
        assert_eq!(t.status_of(0, 1), Some(AllianceStatus::Requested));
        assert!(t.accept_request(0, 1));
        assert!(t.are_mutual(0, 1));
        assert!(t.break_alliance(0, 1));
        assert!(!t.are_allied(0, 1));
    }

    #[test]
    fn alliance_edges_span_all_registered_seats() {
        let mut t = AllianceTable::new();
        for i in 0..=SIDE_MAX {
            t.set_combatant(i, true, false);
        }
        for i in 2..=SIDE_MAX {
            assert!(t.set_formed(0, i, true, false));
            assert!(t.set_formed(1, i, true, false));
        }
        assert_eq!(t.pair_count(), 2 * (usize::from(SIDE_MAX) - 1));
        assert!(t.are_allied(1, SIDE_MAX));
        t.clear();
        assert_eq!(t.pair_count(), 0);
    }

    #[test]
    fn swap_removal_and_clear_keep_directional_indexes_valid() {
        let mut t = AllianceTable::new();
        for pair in [(0, 1), (4, SIDE_MAX), (5, 6)] {
            assert!(t.set_formed(pair.0, pair.1, true, false));
        }
        assert!(t.break_alliance(4, SIDE_MAX));
        assert!(!t.are_allied(4, SIDE_MAX));
        assert!(t.are_allied(5, 6));
        assert!(!t.are_allied(6, 5));
        assert!(t.set_formed(6, 5, true, true));
        assert!(t.are_mutual(5, 6));
        t.clear();
        assert!(!t.are_allied(5, 6));
        assert!(t.set_formed(SIDE_MAX, 4, true, false));
        assert!(!t.are_allied(4, SIDE_MAX));
    }

    #[test]
    fn scenario_one_way_masks() {
        let mut t = AllianceTable::new();
        t.set_combatant(2, true, false);
        t.set_combatant(5, true, false);
        assert!(t.set_formed(2, 5, true, false));
        assert!(t.are_allied(2, 5));
        assert!(!t.are_allied(5, 2));
        assert!(t.set_formed(5, 2, true, true));
        assert!(t.are_mutual(2, 5));
        assert!(t.shares_vision_flag(2, 5));
    }

    #[test]
    fn allies_into_and_human_hostility() {
        let mut t = AllianceTable::new();
        t.set_combatant(0, true, false);
        t.set_combatant(1, true, false);
        t.set_combatant(4, true, true);
        assert!(t.set_formed(0, 1, false, true));
        let mut buf = [0u8; 8];
        let n = t.allies_into(0, &mut buf);
        assert_eq!(n, 1);
        assert_eq!(buf[0], 1);
        assert!(t.human_hostility_remains(|s| s != 255));
        // Defeat humans → only AI left hostile with itself pairs gone.
        assert!(!t.human_hostility_remains(|s| s == 4));
    }
}
