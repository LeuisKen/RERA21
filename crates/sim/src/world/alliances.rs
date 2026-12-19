//! Directional / mutual alliance edges for world diplomacy.
//! Continuous sparse pair table — no string keys, no per-tick allocation.

/// Highest owner side (computer seat 160 → side 162).
pub const SIDE_MAX: u8 = 162;
const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;
/// Cap on concurrent alliance pair rows (MP + scenario overlays).
const PAIR_CAP: usize = 64;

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
    rows: [PairRow; PAIR_CAP],
    len: u8,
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
            rows: [PairRow {
                a: 0,
                b: 0,
                status: AllianceStatus::Requested,
                shares_vision: false,
                directions: None,
            }; PAIR_CAP],
            len: 0,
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
        self.len = 0;
        self.combatant = [false; SIDE_SLOTS];
        self.ai = [false; SIDE_SLOTS];
    }

    pub fn pair_count(&self) -> usize {
        self.len as usize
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
        Alliance {
            formed,
            directions,
        }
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
        let mut hostile_touching_a = false;
        let mut hostile_touching_b = false;
        let mut other_hostile = false;
        for s in 0..=SIDE_MAX {
            if !self.is_combatant(s) {
                continue;
            }
            for t in (s + 1)..=SIDE_MAX {
                if !self.is_combatant(t) {
                    continue;
                }
                if self.are_mutual(s, t) {
                    continue;
                }
                let touches_a = s == a || t == a;
                let touches_b = s == b || t == b;
                let is_ab = (s == a && t == b) || (s == b && t == a);
                if touches_a && !touches_b {
                    hostile_touching_a = true;
                }
                if touches_b && !touches_a {
                    hostile_touching_b = true;
                }
                if !is_ab {
                    other_hostile = true;
                }
            }
        }
        hostile_touching_a && hostile_touching_b && other_hostile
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
    pub fn set_formed(
        &mut self,
        from: u8,
        to: u8,
        scenario: bool,
        shares_vision: bool,
    ) -> bool {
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
        let directions = if scenario {
            Some([true, false])
        } else {
            None
        };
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
        let len = self.len as usize;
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
        while i < self.len as usize {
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

    fn find_index(&self, a: u8, b: u8) -> Option<usize> {
        if a == b {
            return None;
        }
        let len = self.len as usize;
        for i in 0..len {
            let row = &self.rows[i];
            if (row.a == a && row.b == b) || (row.a == b && row.b == a) {
                return Some(i);
            }
        }
        None
    }

    fn push(
        &mut self,
        a: u8,
        b: u8,
        status: AllianceStatus,
        shares_vision: bool,
        directions: Option<[bool; 2]>,
    ) -> bool {
        let n = self.len as usize;
        if n >= PAIR_CAP || a == b {
            return false;
        }
        self.rows[n] = PairRow {
            a,
            b,
            status,
            shares_vision,
            directions,
        };
        self.len = self.len.saturating_add(1);
        true
    }

    fn remove_at(&mut self, i: usize) {
        let n = self.len as usize;
        if i >= n {
            return;
        }
        let last = n - 1;
        if i != last {
            self.rows[i] = self.rows[last];
        }
        self.len = last as u8;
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
