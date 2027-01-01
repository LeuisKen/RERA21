//! How a computer house answers a hit on its base: how much help an attacker is worth, which
//! units help best, and when the same attacker brings help again. The opponents of a skirmish
//! and the houses of a mission share these rules.

/// Used when the rules have no `ComputerBaseDefenseResponse`.
pub(crate) const DEFAULT_RESPONSE: i32 = 3;
/// Used when the rules have no `BaseDefenseDelay`: a quarter of a minute in steps.
pub(crate) const DEFAULT_DELAY: u32 = 225;
/// Most units that one hit can send.
const PLACES: usize = 6;

/// Combined threat of the help for an attacker: its own threat times the factor of the rules.
pub(crate) fn response_budget(posed_threat: i32, factor: i32) -> i32 {
    posed_threat.saturating_mul(factor.max(0))
}

/// Live ground speed in lepton-ish units: trunc(Speed × 256 / 100).
pub(crate) fn combat_speed_lepton(speed: u16) -> i32 {
    (i32::from(speed).saturating_mul(256) / 100).max(0)
}

/// Threat of a unit per step that it needs to bring its weapon into range.
/// All distances, ranges and travel speeds use 1/256 of a cell.
pub(crate) fn defense_score(distance: i32, range: i32, speed: i32, threat: i32) -> i32 {
    if threat <= 0 {
        return 0;
    }
    let remaining = distance.saturating_sub(range);
    let score = threat.wrapping_shl(10);
    if remaining <= 0 {
        return score;
    }
    let travel = (remaining / speed.max(1)).max(1);
    (score / travel).max(1)
}

/// Send the chosen units, best first, until their threat exceeds the budget. `send` returns
/// the threat of a unit that accepted its order. Returns whether the help is sufficient.
pub(crate) fn commit(
    chosen: &[(u32, i32)],
    budget: i32,
    mut send: impl FnMut(u32) -> Option<i32>,
) -> bool {
    let mut committed = 0i32;
    for &(id, _) in chosen {
        if let Some(threat) = send(id) {
            committed = committed.saturating_add(threat);
            if committed > budget {
                return true;
            }
        }
    }
    committed > budget
}

/// Attackers that met sufficient help, and the step from which they bring help again.
#[derive(Clone, Debug, Default)]
pub(crate) struct Answered(Vec<(u32, u32)>);

impl Answered {
    pub(crate) fn expire(&mut self, tick: u32) {
        self.0.retain(|&(_, until)| tick < until);
    }

    pub(crate) fn contains(&self, attacker: u32, tick: u32) -> bool {
        self.0
            .iter()
            .any(|&(id, until)| id == attacker && tick < until)
    }

    pub(crate) fn insert(&mut self, attacker: u32, until: u32) {
        if let Some(slot) = self.0.iter_mut().find(|s| s.0 == attacker) {
            slot.1 = until;
        } else {
            self.0.push((attacker, until));
        }
    }
}

/// Retained six-slot responder list, best first. Ties keep roster order.
pub(crate) struct DefenseSelection {
    budget: i32,
    slots: [(u32, i32); PLACES],
    len: u8,
}

impl DefenseSelection {
    pub(crate) fn new(budget: i32) -> Self {
        Self {
            budget,
            slots: [(0, 0); PLACES],
            len: 0,
        }
    }

    pub(crate) fn budget(&self) -> i32 {
        self.budget
    }

    /// Score ≤ 0: already-engaged attackers refund budget; others ignored.
    /// `self_anchor` multiplies infantry ×100 / others ×10 (yard self-defense).
    pub(crate) fn consider(
        &mut self,
        member: u32,
        mut score: i32,
        infantry: bool,
        self_anchor: bool,
    ) {
        if score == 0 {
            return;
        }
        if self_anchor {
            if infantry {
                score = score.saturating_mul(100);
            } else if score > 0 {
                score = score.saturating_mul(10);
            }
        }
        if score < 0 {
            self.budget = self.budget.saturating_add(score);
            return;
        }
        let len = usize::from(self.len);
        let at = self.slots[..len].partition_point(|&(_, prior)| prior >= score);
        if at == self.slots.len() {
            return;
        }
        // Evict just the last member, even when all six have the same score.
        let end = (len + 1).min(self.slots.len());
        self.slots.copy_within(at..end - 1, at + 1);
        self.slots[at] = (member, score);
        self.len = end as u8;
    }

    pub(crate) fn ranked(&self) -> &[(u32, i32)] {
        &self.slots[..usize::from(self.len)]
    }
}

/// The choice of a house in a mission. It reproduces the places of the reference client, where
/// fewer than six units can answer although more are available: the seventh candidate only sets
/// the lowest score, and a later one takes every place with that score. A unit with several
/// places counts several times.
pub(crate) struct CallSelection {
    budget: i32,
    places: [(u32, i32); PLACES],
    len: usize,
    lowest: i32,
}

impl CallSelection {
    pub(crate) fn new(budget: i32) -> Self {
        Self {
            budget,
            places: [(0, 0); PLACES],
            len: 0,
            lowest: 0,
        }
    }

    pub(crate) fn budget(&self) -> i32 {
        self.budget
    }

    /// A unit that fights the attacker already covers a part of the budget.
    pub(crate) fn engaged(&mut self, threat: i32) {
        self.budget = self.budget.saturating_sub(threat);
    }

    pub(crate) fn consider(&mut self, id: u32, score: i32) {
        if self.len < PLACES {
            self.places[self.len] = (id, score);
            self.len += 1;
        } else if score > self.lowest {
            let mut next = score;
            for place in &mut self.places {
                if place.1 == self.lowest {
                    *place = (id, score);
                } else {
                    next = next.min(place.1);
                }
            }
            self.lowest = next;
        }
    }

    /// Best first. Equal scores change their order in the same way as in the reference client,
    /// because each place draws a random number.
    pub(crate) fn ranked(&mut self) -> &[(u32, i32)] {
        for i in 1..self.len {
            for j in i..self.len {
                if self.places[i - 1].1 < self.places[j].1 {
                    self.places.swap(i - 1, j);
                }
            }
        }
        &self.places[..self.len]
    }
}

#[cfg(test)]
mod tests;
