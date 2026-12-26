//! Live sight / intelligence sharing between parties.
//! Pure policy — match fog layers consume the boolean results.
//!
//! Baseline: `Alliances.haveSharedVision` / `haveSharedIntel`,
//! `MapShroudTrait` AllyReveal + shared-vision merge.
//!
//! Share matrices use packed `u64` bit words (not a dense `bool` grid) so a
//! full SIDE_MAX board stays contiguous and cheap to clear / query.

use alloc::vec;
use alloc::vec::Vec;

use super::alliances::{AllianceTable, SIDE_MAX};

/// Only the player attributes needed for sharing live sight.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisionParty {
    pub id: u16,
    pub observer: bool,
    pub neutral: bool,
    pub passive: bool,
    pub scenario_house: bool,
    pub scenario_control: bool,
    /// Defeated combatants drop from live fog ownership (observers stay).
    pub defeated: bool,
}

impl VisionParty {
    /// Build from seat flags. Callers must pass `defeated` so live fog drops
    /// match MapShroudTrait tick ownership (observers may stay).
    pub fn from_flags(
        id: u16,
        observer: bool,
        neutral: bool,
        passive: bool,
        scenario_house: bool,
        scenario_control: bool,
        defeated: bool,
    ) -> Self {
        Self {
            id,
            observer,
            neutral,
            passive,
            scenario_house,
            scenario_control,
            defeated,
        }
    }
}

/// Resolved alliance permissions in each direction. An unformed link
/// contributes no permission. Sight grants no control over allied units.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisionLink {
    pub allied: [bool; 2],
    pub shares_vision: bool,
}

impl VisionLink {
    /// Whether `a` and `b` may share live sight through this link.
    /// Same id or an observer always passes. Otherwise both alliance
    /// directions must already be true, neither party may be neutral or
    /// passive, and a scenario house also needs mutual control or an
    /// explicit vision share.
    pub fn allows(self, a: VisionParty, b: VisionParty) -> bool {
        if a.id == b.id || a.observer || b.observer {
            return true;
        }
        // Defeated non-observers no longer share live fog (MapShroudTrait tick drop).
        if (a.defeated && !a.observer) || (b.defeated && !b.observer) {
            return false;
        }
        if !(self.allied[0] && self.allied[1]) {
            return false;
        }
        if a.neutral || b.neutral || a.passive || b.passive {
            return false;
        }
        if a.scenario_house || b.scenario_house {
            return (a.scenario_control && b.scenario_control) || self.shares_vision;
        }
        true
    }

    /// Full intelligence (local-control surface). Narrower than live sight:
    /// scenario houses need mutual control; `shares_vision` alone is not enough.
    pub fn allows_intel(self, a: VisionParty, b: VisionParty) -> bool {
        if a.id == b.id || a.observer || b.observer {
            return true;
        }
        if a.defeated || b.defeated {
            return false;
        }
        if !(self.allied[0] && self.allied[1]) {
            return false;
        }
        if a.neutral || b.neutral {
            return false;
        }
        if a.scenario_house || b.scenario_house {
            return a.scenario_control && b.scenario_control;
        }
        true
    }
}

/// AllyReveal: expose an ally base footprint without granting full shared intel.
/// Campaign MultiplayPassive houses must not lift shroud via one-way targeting.
///
/// Mirrors `MapShroudTrait.revealsAlliedBase`: allied, not defeated/passive/neutral,
/// and intel does not already cover the base. Intel coverage:
/// - Scenario houses: [`VisionLink::allows_intel`] (mutual control).
/// - Non-scenario: formed skirmish alliances carry `shares_vision` (baseline
///   `Alliances.request` defaults `sharesVision = !scenarioDefined`); a link
///   with `shares_vision == false` models allied-without-intel for AllyReveal.
pub fn reveals_allied_base(
    viewer: VisionParty,
    owner: VisionParty,
    link: VisionLink,
    ally_reveal: bool,
) -> bool {
    if !ally_reveal || viewer.id == owner.id {
        return false;
    }
    if viewer.defeated || owner.defeated || viewer.observer {
        return false;
    }
    if viewer.passive || owner.passive || viewer.neutral || owner.neutral {
        return false;
    }
    if !(link.allied[0] && link.allied[1]) {
        return false;
    }
    // Shared intel already covers bases; AllyReveal is the weaker path.
    if intel_covers_base(viewer, owner, link) {
        return false;
    }
    true
}

/// Whether full intelligence already exposes `owner`'s base to `viewer`.
fn intel_covers_base(viewer: VisionParty, owner: VisionParty, link: VisionLink) -> bool {
    if viewer.scenario_house || owner.scenario_house {
        return link.allows_intel(viewer, owner);
    }
    // Non-scenario: vision-share on the link is the intel surface used by
    // AllyReveal suppression (skirmish forms set sharesVision; a false flag
    // means allied without that surface).
    link.shares_vision && link.allows_intel(viewer, owner)
}

/// Build a [`VisionLink`] from an [`AllianceTable`] edge.
pub fn link_from_table(table: &AllianceTable, a: u8, b: u8) -> VisionLink {
    VisionLink {
        allied: [table.are_allied(a, b), table.are_allied(b, a)],
        shares_vision: table.shares_vision_flag(a, b),
    }
}

const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;
const SHARE_BITS: usize = SIDE_SLOTS * SIDE_SLOTS;
const SHARE_WORDS: usize = SHARE_BITS.div_ceil(64);

/// Shared-state matrix: which seats currently share live sight with a viewer.
/// Packed `u64` words; rebuild reuses the same allocation.
#[derive(Clone, Debug)]
pub struct VisionShare {
    words: Vec<u64>,
    /// Reused present-side list for rebuild (avoids nested 0..=SIDE_MAX scan pairs).
    present: Vec<u8>,
}

impl Default for VisionShare {
    fn default() -> Self {
        Self::new()
    }
}

impl VisionShare {
    pub fn new() -> Self {
        Self {
            words: vec![0; SHARE_WORDS],
            present: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.words.fill(0);
    }

    pub fn set(&mut self, viewer: u8, peer: u8, on: bool) {
        let Some(bit) = bit_index(viewer, peer) else {
            return;
        };
        set_bit(&mut self.words, bit, on);
    }

    pub fn shares(&self, viewer: u8, peer: u8) -> bool {
        if viewer == peer {
            return true;
        }
        let Some(bit) = bit_index(viewer, peer) else {
            return false;
        };
        get_bit(&self.words, bit)
    }

    /// Recompute mutual live-sight bits from table + party attributes.
    /// `party(side)` returns attributes; absent sides are skipped.
    pub fn rebuild<F>(&mut self, table: &AllianceTable, mut party: F)
    where
        F: FnMut(u8) -> Option<VisionParty>,
    {
        self.clear();
        self.present.clear();
        let mut parties = [None; SIDE_SLOTS];
        for side in 0..=SIDE_MAX {
            if let Some(p) = party(side) {
                parties[side as usize] = Some(p);
                self.present.push(side);
            }
        }
        // Disjoint fields: iterate `present` while writing `words` (avoids E0502).
        for &a in &self.present {
            let Some(pa) = parties[a as usize] else {
                continue;
            };
            for &b in &self.present {
                let Some(pb) = parties[b as usize] else {
                    continue;
                };
                let link = link_from_table(table, a, b);
                if let Some(bit) = bit_index(a, b) {
                    set_bit(&mut self.words, bit, link.allows(pa, pb));
                }
            }
        }
    }

    /// Collect peer sides that currently share live sight with `viewer`.
    /// Writes into `out` (cleared first); reuses caller buffer.
    pub fn peers_into(&self, viewer: u8, out: &mut Vec<u8>) {
        out.clear();
        for peer in 0..=SIDE_MAX {
            if self.shares(viewer, peer) {
                out.push(peer);
            }
        }
    }
}

/// Intelligence-share matrix (stricter than live sight). Same layout as [`VisionShare`].
#[derive(Clone, Debug)]
pub struct IntelShare {
    words: Vec<u64>,
    present: Vec<u8>,
}

impl Default for IntelShare {
    fn default() -> Self {
        Self::new()
    }
}

impl IntelShare {
    pub fn new() -> Self {
        Self {
            words: vec![0; SHARE_WORDS],
            present: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.words.fill(0);
    }

    pub fn set(&mut self, viewer: u8, peer: u8, on: bool) {
        let Some(bit) = bit_index(viewer, peer) else {
            return;
        };
        set_bit(&mut self.words, bit, on);
    }

    pub fn shares(&self, viewer: u8, peer: u8) -> bool {
        if viewer == peer {
            return true;
        }
        let Some(bit) = bit_index(viewer, peer) else {
            return false;
        };
        get_bit(&self.words, bit)
    }

    pub fn rebuild<F>(&mut self, table: &AllianceTable, mut party: F)
    where
        F: FnMut(u8) -> Option<VisionParty>,
    {
        self.clear();
        self.present.clear();
        let mut parties = [None; SIDE_SLOTS];
        for side in 0..=SIDE_MAX {
            if let Some(p) = party(side) {
                parties[side as usize] = Some(p);
                self.present.push(side);
            }
        }
        // Disjoint fields: iterate `present` while writing `words` (avoids E0502).
        for &a in &self.present {
            let Some(pa) = parties[a as usize] else {
                continue;
            };
            for &b in &self.present {
                let Some(pb) = parties[b as usize] else {
                    continue;
                };
                let link = link_from_table(table, a, b);
                if let Some(bit) = bit_index(a, b) {
                    set_bit(&mut self.words, bit, link.allows_intel(pa, pb));
                }
            }
        }
    }

    /// Collect intel peers into `out` (cleared first).
    pub fn peers_into(&self, viewer: u8, out: &mut Vec<u8>) {
        out.clear();
        for peer in 0..=SIDE_MAX {
            if self.shares(viewer, peer) {
                out.push(peer);
            }
        }
    }
}

fn bit_index(viewer: u8, peer: u8) -> Option<usize> {
    let v = viewer as usize;
    let p = peer as usize;
    if v < SIDE_SLOTS && p < SIDE_SLOTS {
        Some(v * SIDE_SLOTS + p)
    } else {
        None
    }
}

fn get_bit(words: &[u64], bit: usize) -> bool {
    let w = bit / 64;
    let b = bit % 64;
    words.get(w).is_some_and(|word| (word >> b) & 1 != 0)
}

fn set_bit(words: &mut [u64], bit: usize, on: bool) {
    let w = bit / 64;
    let b = bit % 64;
    let Some(word) = words.get_mut(w) else {
        return;
    };
    if on {
        *word |= 1u64 << b;
    } else {
        *word &= !(1u64 << b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::alliances::AllianceTable;

    #[test]
    fn intel_stricter_than_sight_for_scenario() {
        let a = VisionParty {
            id: 1,
            scenario_house: true,
            scenario_control: false,
            ..Default::default()
        };
        let b = VisionParty {
            id: 2,
            scenario_house: true,
            scenario_control: true,
            ..Default::default()
        };
        let link = VisionLink {
            allied: [true, true],
            shares_vision: true,
        };
        assert!(link.allows(a, b));
        assert!(!link.allows_intel(a, b));
        assert!(link.allows_intel(
            VisionParty {
                scenario_control: true,
                ..a
            },
            b
        ));
    }

    #[test]
    fn share_matrix_rebuilds_from_table() {
        let mut table = AllianceTable::new();
        table.set_combatant(0, true, false);
        table.set_combatant(1, true, false);
        table.set_combatant(4, true, true);
        assert!(table.set_formed(0, 1, false, true));
        let mut share = VisionShare::new();
        share.rebuild(&table, |side| match side {
            0 | 1 | 4 => Some(VisionParty {
                id: u16::from(side),
                ..Default::default()
            }),
            _ => None,
        });
        assert!(share.shares(0, 1));
        assert!(share.shares(1, 0));
        assert!(!share.shares(0, 4));
        assert!(share.shares(0, 0));
        let mut peers = Vec::new();
        share.peers_into(0, &mut peers);
        assert!(peers.contains(&0) && peers.contains(&1));
    }

    #[test]
    fn ally_reveal_exposes_base_without_intel() {
        let viewer = VisionParty {
            id: 0,
            ..Default::default()
        };
        let owner = VisionParty {
            id: 1,
            ..Default::default()
        };
        let link = VisionLink {
            allied: [true, true],
            shares_vision: false,
        };
        assert!(reveals_allied_base(viewer, owner, link, true));
        assert!(!reveals_allied_base(viewer, owner, link, false));
        // Full intel already covers — AllyReveal stays off.
        let intel_link = VisionLink {
            allied: [true, true],
            shares_vision: true,
        };
        // Non-scenario mutual allies have intel via allows_intel.
        assert!(intel_link.allows_intel(viewer, owner));
        assert!(!reveals_allied_base(viewer, owner, intel_link, true));
    }

    #[test]
    fn defeated_drops_live_sight_keeps_observer() {
        let a = VisionParty {
            id: 0,
            defeated: true,
            ..Default::default()
        };
        let b = VisionParty {
            id: 1,
            ..Default::default()
        };
        let link = VisionLink {
            allied: [true, true],
            shares_vision: true,
        };
        assert!(!link.allows(a, b));
        assert!(link.allows(
            VisionParty {
                observer: true,
                ..a
            },
            b
        ));
    }

    #[test]
    fn share_words_are_contiguous_not_bool_grid() {
        let share = VisionShare::new();
        assert_eq!(share.words.len(), SHARE_WORDS);
        const { assert!(SHARE_WORDS * 64 >= SHARE_BITS) };
        // Empty board: no bit set.
        assert!(!share.shares(0, 1));
    }
}
